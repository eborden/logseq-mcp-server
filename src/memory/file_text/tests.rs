//! The tests of the Markdown subset a memory write accepts (`src/memory/file_text.rs`).

use super::*;

/// The blocks as `depth: content`, in page order.
fn outline(blocks: &[Block]) -> Vec<(usize, String)> {
    fn add(blocks: &[Block], depth: usize, out: &mut Vec<(usize, String)>) {
        for block in blocks {
            out.push((depth, block.content().to_owned()));
            add(block.children(), depth + 1, out);
        }
    }
    let mut out = Vec::new();
    add(blocks, 1, &mut out);
    out
}

fn parsed(text: &str) -> FileText {
    FileText::parse(text).unwrap_or_else(|refusal| panic!("{text:?} should parse: {refusal}"))
}

fn blocks(text: &str) -> Vec<(usize, String)> {
    outline(parsed(text).blocks())
}

fn expected(blocks: &[(usize, &str)]) -> Vec<(usize, String)> {
    blocks.iter().map(|(depth, content)| (*depth, (*content).to_owned())).collect()
}

fn properties(text: &str) -> Vec<(String, String)> {
    parsed(text).properties().iter().map(|p| (p.key().to_owned(), p.value().to_owned())).collect()
}

fn pairs(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect()
}

fn refused(text: &str) -> (Option<usize>, Reason) {
    match FileText::parse(text) {
        Ok(parsed) => panic!("{text:?} should be refused, but parsed to {parsed:?}"),
        Err(refusal) => (refusal.line, refusal.reason),
    }
}

const UUID: &str = "12345678-9abc-4def-8123-456789abcdef";

#[test]
fn both_property_forms_give_the_same_properties() {
    let want = pairs(&[("description", "Alice wants [[project atlas]] notes, #short"), ("memory-type", "feedback")]);
    for text in [
        "description:: Alice wants [[project atlas]] notes, #short\nmemory-type::   feedback  \n\n- body",
        "---\ndescription: Alice wants [[project atlas]] notes, #short\nmemory-type:   feedback  \n---\n\n- body",
        "\n\n---\ndescription: Alice wants [[project atlas]] notes, #short\n\nmemory-type: feedback\n---  \n- body",
        "---\ndescription:: Alice wants [[project atlas]] notes, #short\nmemory-type::feedback\n---\n- body",
        "  description:: Alice wants [[project atlas]] notes, #short\n\nmemory-type:: feedback\n- body",
    ] {
        assert_eq!(properties(text), want, "{text:?}");
        assert_eq!(blocks(text), expected(&[(1, "body")]), "{text:?}");
    }
}

#[test]
fn a_value_is_one_line_kept_as_written() {
    for (text, value) in [
        ("learned:: [[Jan 1st, 2025]]", "[[Jan 1st, 2025]]"),
        ("learned:: a :: b", "a :: b"),
        ("---\nlearned: a: b\n---", "a: b"),
        ("---\nlearned: \"Alice\"\n---", "\"Alice\""),
        ("learned:: #project", "#project"),
    ] {
        assert_eq!(properties(text), pairs(&[("learned", value)]), "{text:?}");
    }
    for (value, reason) in [
        (format!("(({UUID}))"), Reason::BlockReference),
        ("{{x}}".to_owned(), Reason::Macro),
        ("<br>".to_owned(), Reason::Html),
        ("a\u{a0}b".to_owned(), Reason::Character),
        ("x\r".to_owned(), Reason::Character),
    ] {
        assert_eq!(refused(&format!("description:: {value}")), (Some(1), reason), "{value:?}");
        assert_eq!(refused(&format!("---\ndescription: {value}\n---")), (Some(2), reason), "{value:?}");
    }
}

#[test]
fn the_marker_may_be_repeated_as_true_and_is_not_kept() {
    assert_eq!(properties("agent-memory:: true\ndescription:: d"), pairs(&[("description", "d")]));
    assert_eq!(properties("---\nagent-memory: true\n---"), pairs(&[]));
    for value in ["false", "True", "\"true\"", "yes"] {
        assert_eq!(refused(&format!("agent-memory:: {value}")), (Some(1), Reason::MarkerValue), "{value}");
    }
}

#[test]
fn a_text_of_properties_alone_has_no_block_and_an_empty_text_has_neither() {
    assert_eq!(blocks("description:: d\n\n"), expected(&[]));
    for text in ["", "\n\n", "   "] {
        assert_eq!(parsed(text), FileText { properties: vec![], blocks: vec![] });
    }
}

#[test]
fn every_built_in_key_of_logseq_is_refused_and_the_list_is_pinned() {
    // logseq/og 1.0.0: property.cljs `hidden-built-in-properties`, `editable-built-in-properties`,
    // `editable-linkable-built-in-properties`, `editable-view-and-table-properties`, and srs.cljs's cards
    let source = "alias aliases tags title icon template template-including-parent public filters \
        exclude-from-graph-view logseq.query/nlp-date macro filetags logseq.color logseq.table.version \
        logseq.table.compact logseq.table.headers logseq.table.hover logseq.table.borders logseq.table.stripes \
        logseq.table.max-width id custom-id background-color background_color heading collapsed created-at \
        updated-at last-modified-at created_at last_modified_at query-table query-properties query-sort-by \
        query-sort-desc ls-type hl-type hl-page hl-stamp hl-color logseq.macro-name logseq.macro-arguments \
        logseq.order-list-type logseq.tldraw.page logseq.tldraw.shape todo doing now later done \
        card-last-interval card-repeats card-last-reviewed card-next-schedule card-ease-factor card-last-score";
    let mut source: Vec<&str> = source.split_whitespace().collect();
    let mut listed = BUILT_IN_KEYS.to_vec();
    source.sort_unstable();
    listed.sort_unstable();
    assert_eq!(listed, source);
    for key in ["alias", "title", "id", "template", "tags", "collapsed", "todo", "card-repeats"] {
        assert_eq!(refused(&format!("{key}:: x")), (Some(1), Reason::BuiltInKey), "{key}");
        assert_eq!(refused(&format!("---\n{key}: x\n---")), (Some(2), Reason::BuiltInKey), "{key}");
    }
}

#[test]
fn a_property_block_is_refused_naming_the_line() {
    for (text, line, reason) in [
        ("description:: d\nDescription:: d", 2, Reason::PropertyKey),
        ("my_key:: v", 1, Reason::PropertyKey),
        ("a.b:: v", 1, Reason::PropertyKey),
        ("-key:: v", 1, Reason::PropertyKey),
        ("---\nmy key: v\n---", 2, Reason::PropertyKey),
        ("---\ndescription: d\n  more of it\n---", 3, Reason::NotAProperty),
        ("---\nlist:\n- a\n---", 2, Reason::EmptyValue),
        ("---\nlist: a\n- a\n---", 3, Reason::NotAProperty),
        ("---\njust text\n---", 2, Reason::NotAProperty),
        ("---\ndescription: d\n- body", 1, Reason::UnclosedProperties),
        ("---", 1, Reason::UnclosedProperties),
        ("description::", 1, Reason::EmptyValue),
        ("description::   \n- body", 1, Reason::EmptyValue),
        ("memory-type:: user\nmemory-type:: project", 2, Reason::RepeatedKey),
        ("agent-memory:: true\nagent-memory:: true", 2, Reason::RepeatedKey),
        ("---\nmemory-type: user\nmemory-type: user\n---", 3, Reason::RepeatedKey),
    ] {
        assert_eq!(refused(text), (Some(line), reason), "{text:?}");
    }
}

#[test]
fn the_number_of_properties_is_capped() {
    let most: String = (0..MAX_PROPERTIES).map(|n| format!("k{n}:: v\n")).collect();
    assert_eq!(parsed(&format!("agent-memory:: true\n{most}")).properties().len(), MAX_PROPERTIES);
    assert_eq!(refused(&format!("{most}one-more:: v")), (Some(MAX_PROPERTIES + 1), Reason::TooManyProperties));
}

#[test]
fn a_property_line_in_the_body_is_refused() {
    for (text, line) in [
        ("- body\ndescription:: d", 2),
        ("body\n  description:: d", 2),
        ("- body\n- description:: d", 2),
        ("## description:: d", 1),
        ("description:: d\ntext\nmore:: m", 3),
        ("---\ndescription: d\n---\nmemory-type:: user", 4),
        ("- a\n  id:: 12345678-9abc-4def-8123-456789abcdef", 2),
        ("- a\n  * Note:: x", 2),
        ("- a\n  a.b:: x", 2),
        ("- a\n  key::", 2),
        ("- a\n  key::\tvalue", 2),
    ] {
        assert_eq!(refused(text), (Some(line), Reason::PropertyLine), "{text:?}");
    }
    assert_eq!(parse_blocks("agent-memory:: true").unwrap_err().reason, Reason::PropertyLine);
}

#[test]
fn plain_text_links_tags_lists_and_inline_formatting_are_stored_as_written() {
    for line in [
        "Alice likes short notes.",
        "Ünïcode: naïve café, 日本語, “quotes” — and emoji 👩‍💻",
        "「かぎ括弧」",
        "[[project atlas]] and [a link](https://example.com/a_(b)) and ![an image](u.png)",
        "#tag #[[two words]] C# a|b a > b, a < b, x <= y, 5 < 6",
        "**bold** *italic* _also_ __strong__ ~~struck~~ ^^marked^^ ==marked== `code`",
        "(an aside) \"said\" 'said' .env /etc/hosts @alice $5 ~/notes",
        "2025 was fine, 1) one, 1.5 hours, $x^2$",
        "std::fmt is used, a :: b, see note:: here",
        "TODOs are tracked, a TODO later",
        "Scheduled: Friday, Deadline: [[Jan 1st, 2025]]",
    ] {
        assert_eq!(blocks(&format!("- {line}")), expected(&[(1, line)]), "{line:?}");
    }
    for text in ["Steps:\n1. build\n2. test", "* [ ] a\n* [x] b\n+ c", "Why: x\n\nHow: y", "a\n  b\n#tag\n* c"] {
        assert_eq!(blocks(text), expected(&[(1, text)]), "{text:?}");
    }
}

#[test]
fn a_line_outside_the_subset_is_refused_with_its_reason() {
    let reference = format!("(({UUID}))");
    for (line, reason) in [
        // where a line starts
        ("> quoted", Reason::LineStart),
        ("| a | b |", Reason::LineStart),
        (": definition", Reason::LineStart),
        (":PROPERTIES:", Reason::LineStart),
        (":END:", Reason::LineStart),
        ("---", Reason::LineStart),
        ("***", Reason::LineStart),
        ("___", Reason::LineStart),
        ("===", Reason::LineStart),
        ("-b", Reason::LineStart),
        ("\\alpha", Reason::LineStart),
        ("<T> is the type", Reason::LineStart),
        ("{x}", Reason::LineStart),
        ("] a", Reason::LineStart),
        ("* - x", Reason::LineStart),
        ("1. > x", Reason::LineStart),
        // wherever it sits
        ("x {{embed [[project atlas]]}}", Reason::Macro),
        ("`{{x}}`", Reason::Macro),
        (&reference, Reason::BlockReference),
        ("f((x))", Reason::BlockReference),
        ("x #+BEGIN_QUERY", Reason::Directive),
        ("x $$y$$", Reason::Latex),
        ("x \\begin{equation}", Reason::Latex),
        ("x \\(y\\)", Reason::Latex),
        ("x [#A]", Reason::Priority),
        ("x[^1]", Reason::Footnote),
        ("x [:div]", Reason::Hiccup),
        ("a <br> b", Reason::Html),
        ("a <br/> b", Reason::Html),
        ("<!-- a note -->x", Reason::LineStart),
        ("x <!-- a note -->", Reason::Html),
        ("see <https://example.com>", Reason::Html),
        ("x <<target>>", Reason::Html),
        // schedules
        ("SCHEDULED: <2025-01-01 Wed>", Reason::Schedule),
        ("DEADLINE:", Reason::Schedule),
        ("due deadline: <2025-01-01 Wed>", Reason::Schedule),
        ("x Scheduled: [2025-01-01 Wed]", Reason::Schedule),
    ] {
        assert_eq!(refused(&format!("- a\n  {line}")), (Some(2), reason), "continuation {line:?}");
        assert_eq!(refused(&format!("- {line}")), (Some(1), reason), "bullet {line:?}");
        assert_eq!(parsed(&format!("```\n{line}\n```")).blocks().len(), 1, "fenced {line:?}");
    }
}

#[test]
fn a_space_or_control_character_that_is_not_plain_is_refused_even_in_a_fence() {
    for c in ['\r', '\u{b}', '\u{c}', '\u{1a}', '\0', '\u{85}', '\u{a0}', '\u{2003}', '\u{2028}', '\u{3000}', '\u{200b}', '\u{202e}', '\u{feff}'] {
        for text in [format!("a{c}b"), format!("{c}a"), format!("a\n{c}"), format!("```\n{c}\n```")] {
            assert_eq!(refused(&text).1, Reason::Character, "{text:?}");
        }
    }
    assert_eq!(refused("a\r\nb"), (Some(1), Reason::Character));
}

#[test]
fn a_bullet_starts_a_block_and_indentation_nests_it() {
    let text = "- a\n  - b\n    - c\n  - d\n- e\n      - f\n  - g";
    assert_eq!(blocks(text), expected(&[(1, "a"), (2, "b"), (3, "c"), (2, "d"), (1, "e"), (2, "f"), (2, "g")]));
    // tabs nest as LogSeq's own files write them
    assert_eq!(blocks("- a\n\t- b\n\t  more\n\t\t- c\n- d"), expected(&[(1, "a"), (2, "b\nmore"), (3, "c"), (1, "d")]));
    assert_eq!(blocks("  - a\n- b"), expected(&[(1, "a"), (1, "b")]));
    assert_eq!(blocks("Intro:\n- a\n- b"), expected(&[(1, "Intro:"), (1, "a"), (1, "b")]));
    assert_eq!(blocks("Intro:\n  - a"), expected(&[(1, "Intro:"), (2, "a")]));
    assert_eq!(blocks("-\n- \n-\ta\n-    b"), expected(&[(1, ""), (1, ""), (1, "a"), (1, "b")]));
}

#[test]
fn other_lines_continue_a_block() {
    assert_eq!(blocks("- a\n  b\nc\n      d"), expected(&[(1, "a\nb\nc\n    d")]));
    assert_eq!(blocks("- a\n  - b\n  c"), expected(&[(1, "a"), (2, "b\nc")]));
    // blank lines and blanks at the ends of a block are not stored
    assert_eq!(blocks("\n- a  \n\n- b\n\n\n"), expected(&[(1, "a"), (1, "b")]));
    assert_eq!(blocks("-\n  text"), expected(&[(1, "text")]));
    assert_eq!(blocks("-\n      text"), expected(&[(1, "text")]));
    assert_eq!(blocks("- a  \n  b  "), expected(&[(1, "a  \nb")]));
}

#[test]
fn a_line_logseq_would_cut_at_starts_a_new_block() {
    // every cut shape of the probe: `-` or a run of `#`, indented or not, before a space, a tab or the end
    for marker in ["#", "##", "###", "######"] {
        for line in [format!("{marker} h"), format!("{marker}\th")] {
            for indent in ["", "  ", "\t"] {
                let text = format!("a\n{indent}{line}\nafter");
                assert_eq!(blocks(&text), expected(&[(1, "a"), (1, &format!("{line}\nafter"))]), "{text:?}");
            }
        }
    }
    for line in ["- b", "-\tb"] {
        assert_eq!(blocks(&format!("a\n{line}")), expected(&[(1, "a"), (1, "b")]), "{line:?}");
        assert_eq!(blocks(&format!("a\n    {line}")), expected(&[(1, "a"), (2, "b")]), "{line:?}");
    }
    assert_eq!(blocks("a\n-"), expected(&[(1, "a"), (1, "")]));
    // a heading with no title, or of more than six, is outside the subset
    for text in ["a\n##", "a\n####### h"] {
        assert_eq!(refused(text), (Some(2), Reason::LineStart), "{text:?}");
    }
}

#[test]
fn a_heading_is_the_sibling_of_the_deepest_block_indented_no_more_than_it() {
    assert_eq!(blocks("- a\n  ## h\n  more"), expected(&[(1, "a"), (1, "## h\nmore")]));
    assert_eq!(blocks("- a\n  - b\n## h"), expected(&[(1, "a"), (2, "b"), (1, "## h")]));
    assert_eq!(blocks("- a\n  - b\n    ## h"), expected(&[(1, "a"), (2, "b"), (2, "## h")]));
    assert_eq!(blocks("- a\n  ## h\n  - b"), expected(&[(1, "a"), (1, "## h"), (2, "b")]));
    assert_eq!(blocks("## h\ntext\n- a"), expected(&[(1, "## h\ntext"), (1, "a")]));
    assert_eq!(blocks("- ## 1. Intro"), expected(&[(1, "## 1. Intro")]));
}

#[test]
fn a_code_fence_stays_whole() {
    for fence in ["```", "~~~", "````"] {
        let text = format!("- a\n  {fence}rust\n  - not a block\n  # nor this\n\n  key:: v\n  {{{{x}}}} (({UUID})) <div>\n  {fence}\n- b");
        let code = format!("a\n{fence}rust\n- not a block\n# nor this\n\nkey:: v\n{{{{x}}}} (({UUID})) <div>\n{fence}");
        assert_eq!(blocks(&text), expected(&[(1, &code), (1, "b")]), "{text:?}");
    }
    assert_eq!(blocks("- ``` c++\n  - x\n      y\n  ```"), expected(&[(1, "``` c++\n- x\n    y\n```")]));
    // a line indented less than the block stays in the fence
    assert_eq!(blocks("- a\n  ```\n- x\n  ```"), expected(&[(1, "a\n```\n- x\n```")]));
    // a longer closing fence closes a shorter one
    assert_eq!(blocks("```\n- x\n````\n- b"), expected(&[(1, "```\n- x\n````"), (1, "b")]));
}

#[test]
fn a_fence_that_would_not_stay_whole_is_refused() {
    for (text, line, reason) in [
        ("```", 1, Reason::UnclosedFence),
        ("a\n```\n- b", 2, Reason::UnclosedFence),
        ("- a\n- ~~~\n  code", 2, Reason::UnclosedFence),
        ("```\n```\n```", 3, Reason::UnclosedFence),
        // LogSeq closes a fence at any line that starts with ``` or ~~~
        ("```\n~~~\n```", 2, Reason::Fence),
        ("~~~\n```\n~~~", 2, Reason::Fence),
        ("````\n```\n````", 2, Reason::Fence),
        ("```\n```rust\n```", 2, Reason::Fence),
        // only a language word opens one, and only at the start of a line
        ("```x``` is code", 1, Reason::Fence),
        ("``` {.a}\n```", 1, Reason::Fence),
        ("## ```\n```", 1, Reason::Fence),
        ("* ```\n```", 1, Reason::Fence),
        // after a list item LogSeq does not read it as a fence
        ("x\n+ p\n```\n- y\n```", 3, Reason::Fence),
        ("* p\n\nz\n\n```\n- y\n```", 5, Reason::Fence),
        ("x\n10. p\n~~~\n~~~", 3, Reason::Fence),
    ] {
        assert_eq!(refused(text), (Some(line), reason), "{text:?}");
    }
}

#[test]
fn a_task_marker_at_the_start_of_a_block_is_refused() {
    for marker in TASK_MARKERS {
        for (text, line) in [
            (format!("- {marker} call Bob"), 1),
            (format!("- {marker}"), 1),
            (format!("{marker} call Bob"), 1),
            (format!("- a\n## {marker} call Bob"), 2),
            (format!("- * {marker} x"), 1),
            (format!("-\n\n  {marker} x"), 3),
        ] {
            assert_eq!(refused(&text), (Some(line), Reason::TaskMarker), "{text:?}");
        }
        // only the start of a block makes a task
        assert_eq!(blocks(&format!("- a\n  {marker} x")), expected(&[(1, &format!("a\n{marker} x"))]));
    }
}

/// Each was accepted by the parser that listed what to refuse, and cut, merged or made a task by LogSeq (PR #931).
#[test]
fn what_logseq_was_seen_to_cut_merge_or_act_on_is_refused() {
    let mut texts: Vec<String> = [
        // blanks that were trimmed away after the checks, and a BOM that LogSeq drops
        "\u{a0}TODO x",
        "\u{3000}TODO x",
        "\u{b}TODO x",
        "\u{a0}SCHEDULED:",
        "a\n-\u{a0}",
        "a\n-\u{b}",
        "a\n##\u{3000}",
        "\u{a0}```\nfoo",
        "- a\n- \u{feff}TODO x",
        // a priority of more than one byte opens no fence
        "[#abc] ```\n- x\n```",
        "[#AB] ```\n- x\n```",
        "## [#abc] ```\n- x\n```",
        "[#] ```\n- x\n```",
        "[#é] ```\n- x\n```",
        // a marker right after a priority
        "[#A]- lost",
        "[#A]# lost",
        "## [#A]- lost",
        "- [#A]-\nnext line",
        // a line of blanks that are not LogSeq's ends no quote or paragraph
        "> q\n\u{a0}\n```\n- x\n```",
        "a\n\u{a0}\n: def",
        // a hiccup form that LogSeq does not read as one
        "[:div\n* p\n]\n```\n- y\n```",
        "[:x\n> q\n]\n```\n- y\n```",
        "<div />\n- middle\n- </div>",
        "<br />\n- middle\n- </br>",
        "x Scheduled: [2025-01-01 Wed]",
    ]
    .map(str::to_owned)
    .to_vec();
    // tags that only look as if they close themselves
    for (tag, name) in [
        ("<br />", "br"),
        ("<img />", "img"),
        ("<div />", "div"),
        ("<img src=x />", "img"),
        ("<img src=\"https://example.com/a.png\" />", "img"),
        ("<br a />", "br"),
        ("<a href=https://example.com/>", "a"),
    ] {
        texts.push(format!("{tag}\n```\n</{name}>\n- x\n```"));
    }
    for text in texts {
        assert!(FileText::parse(&text).is_err(), "{text:?}");
        assert_ne!(findings(&text), vec![], "{text:?}");
    }
    // the content an edit would send is judged as it is, not as trimmed
    assert_ne!(findings("\nTODO y"), vec![]);
    assert_ne!(findings("\u{a0}TODO y"), vec![]);
}

#[test]
fn every_block_of_an_accepted_text_has_no_finding() {
    let fragments = ["a", "- a", "  - b", "\t", "", "## h", "* c", "```", "~~~", "-", "- x  ", "  TODO", "[#A]", "\u{a0}", "> q", "#t"];
    let mut accepted = 0;
    for a in fragments {
        for b in fragments {
            for c in fragments {
                for d in fragments {
                    if let Ok(parsed) = FileText::parse(&[a, b, c, d].join("\n")) {
                        accepted += 1;
                        for (_, content) in self::outline(parsed.blocks()) {
                            assert_eq!(findings(&content), vec![], "{content:?} from {:?}", [a, b, c, d]);
                        }
                    }
                }
            }
        }
    }
    assert!(accepted > 1_000, "{accepted}");
}

/// An edit refuses what it adds to a block's findings. A block edited in LogSeq may hold markup already, and a fence
/// added after it protects nothing: each of these split on the fixture instance (PR #931).
#[test]
fn a_line_logseq_takes_out_of_a_fence_is_refused_there() {
    let lines = [
        "id:: x", "ID:: x", "  iD:: x", "\tid:: x", "id::", ":id: x", ":ID:x", ":id:", "custom_id:: x", "CUSTOM_ID:: x",
        ":custom_id: x",
    ];
    for line in lines {
        for fence in ["```", "~~~"] {
            let text = format!("- intro\n  {fence}\n  {line}\n  keep\n  {fence}");
            assert_eq!(
                FileText::parse(&text).unwrap_err(),
                Refusal::at(3, Reason::DroppedFromFence),
                "{text:?}"
            );
        }
    }
    // a drawer is rewritten as property lines; its opening or its end alone is stored
    for text in ["- ```\n  :PROPERTIES:\n  :a: b\n  :END:\n  ```", "- ```\n  :properties:  \n  :end:\n  ```"] {
        assert_eq!(FileText::parse(text).unwrap_err(), Refusal::at(2, Reason::DroppedFromFence), "{text:?}");
    }
    assert!(FileText::parse("- ```\n  :END:\n  :PROPERTIES:\n  :a: b\n  ```").is_ok());
    // the fence stays open, so an edit sees that one finding and no other
    let found = findings("a\n```\nid:: x\n- b\n```");
    assert_eq!(found.iter().map(|f| (f.line, f.reason)).collect::<Vec<_>>(), [(3, Reason::DroppedFromFence)]);
    // the other property-like lines are stored in a fence
    let kept = "x id:: a\nids:: a\nuuid:: a\ncustom-id:: a\ncollapsed:: true\nheading:: true\nalias:: a\n:key: a\n:END:\n:LOGBOOK:";
    assert!(FileText::parse(&format!("- ```\n{}\n  ```", kept.lines().map(|l| format!("  {l}")).collect::<Vec<_>>().join("\n"))).is_ok());
}

#[test]
fn a_fence_added_after_markup_a_block_holds_shows_as_new_findings() {
    for (before, after) in [
        ("> q", "> q\n```\n- y\n```"),
        ("<div>", "<div>\n```\n</div>\n- y\n```"),
        ("$$", "$$\n```\n$$\n- y\n```"),
        // a character that is not stored counts too, inside a fence as before one
        ("a\u{a0}b", "a\u{a0}b\n```\n- y\n```"),
        ("```\n\u{a0}", "```\n\u{a0}\n- y\n```"),
    ] {
        let had = findings(before);
        let added = findings(after).into_iter().filter(|new| !had.iter().any(|old| old.text == new.text));
        assert!(added.map(|finding| finding.reason).any(|reason| reason == Reason::Cut), "{after:?}");
    }
}

#[test]
fn the_size_caps_are_exact() {
    let line = "a".repeat(MAX_LINE_CHARS);
    assert_eq!(blocks(&line).len(), 1);
    assert_eq!(refused(&format!("x\n{line}a")), (Some(2), Reason::LineTooLong));

    // characters, not bytes
    let full = format!("{}\n", "é".repeat(999)).repeat(MAX_TEXT_CHARS / 1_000);
    assert_eq!(full.chars().count(), MAX_TEXT_CHARS);
    assert!(FileText::parse(&full).is_ok());
    assert_eq!(refused(&format!("{full}a")), (None, Reason::TooManyChars));

    let most = "- a\n".repeat(MAX_BLOCKS);
    assert_eq!(blocks(&most).len(), MAX_BLOCKS);
    assert_eq!(refused(&format!("{most}- b")), (Some(MAX_BLOCKS + 1), Reason::TooManyBlocks));

    let nest = |depth: usize| (0..depth).map(|level| format!("{}- a\n", "  ".repeat(level))).collect::<String>();
    assert_eq!(blocks(&nest(MAX_DEPTH)).last(), Some(&(MAX_DEPTH, "a".to_owned())));
    assert_eq!(refused(&nest(MAX_DEPTH + 1)), (Some(MAX_DEPTH + 1), Reason::TooDeep));
}

#[test]
fn no_line_of_an_accepted_text_is_lost() {
    let text = "description:: d\n\nIntro of the note\nsecond line\n- alpha\n    - beta\n      gamma\n  ## Delta\n  epsilon\n\n\
        \t- zeta\n```\n- eta\n# theta\n\n  iota\n```\n-\n- kappa\nlambda\n#mu\n* nu\n1. xi\npi";
    let body: Vec<&str> = text.lines().skip(1).filter(|line| !line.trim().is_empty()).collect();
    let stored: Vec<String> = blocks(text).iter().flat_map(|(_, content)| content.lines().map(str::to_owned).collect::<Vec<_>>()).collect();
    let mut rest = stored.iter();
    for line in body {
        // a stored line lacks only its indentation and, when it starts a block, the `-`
        let whole = line.trim();
        let unmarked = whole.strip_prefix('-').filter(|after| after.is_empty() || after.starts_with(' ')).map(str::trim);
        if unmarked != Some("") {
            assert!(rest.any(|kept| kept.trim() == whole || Some(kept.trim()) == unmarked), "{line:?} is in no block, in order: {stored:?}");
        }
    }
}

#[test]
fn a_refusal_says_the_line_and_the_reason_and_none_of_the_text() {
    let refusal = FileText::parse("- a\n- TODO Alice's secret").unwrap_err();
    assert_eq!(refusal.to_string(), "line 2: a block that starts with a task marker (TODO, DONE and so on) becomes a task");
    let refusal = FileText::parse(&"a ".repeat(MAX_TEXT_CHARS)).unwrap_err();
    assert_eq!(refusal.to_string(), "the text has more than 16000 characters");
}

#[test]
fn the_limits_in_the_messages_are_the_limits_applied() {
    for (reason, limit) in [
        (Reason::TooManyChars, MAX_TEXT_CHARS),
        (Reason::TooManyBlocks, MAX_BLOCKS),
        (Reason::TooDeep, MAX_DEPTH),
        (Reason::LineTooLong, MAX_LINE_CHARS),
        (Reason::TooManyProperties, MAX_PROPERTIES),
    ] {
        let message = Refusal { line: None, reason }.to_string();
        assert!(message.contains(&limit.to_string()), "{message}");
    }
}

#[test]
fn added_blocks_are_parsed_as_the_body_is() {
    assert_eq!(outline(&parse_blocks("- a\n  - b").unwrap()), expected(&[(1, "a"), (2, "b")]));
    assert_eq!(parse_blocks("description:: d\n- a").unwrap_err().reason, Reason::PropertyLine);
}

#[test]
fn findings_say_everything_a_content_holds_that_would_not_be_stored() {
    let found = |content| findings(content).iter().map(|f| (f.line, f.reason, f.text.to_owned())).collect::<Vec<_>>();
    let want = |found: &[(usize, Reason, &str)]| found.iter().map(|(l, r, t)| (*l, *r, (*t).to_owned())).collect::<Vec<_>>();
    assert_eq!(
        found("a\n```\n{{fenced}}\n```\nb {{c}}\nkey:: v\n- d\n  ## e"),
        want(&[
            (5, Reason::Macro, "b {{c}}"),
            (6, Reason::PropertyLine, "key:: v"),
            (7, Reason::Cut, "- d"),
            (8, Reason::Cut, "  ## e"),
        ])
    );
    // all of an unclosed fence, so that a change anywhere after it shows
    assert_eq!(found("a\n```\nb\n- c"), want(&[(2, Reason::UnclosedFence, "```\nb\n- c")]));
    // LogSeq drops the blanks at the ends, so what it would read is not this
    assert_eq!(found("a\n"), want(&[(1, Reason::Padded, "a\n")]));
    assert_eq!(found(" a"), want(&[(1, Reason::Padded, " a")]));
    for content in ["", "- ", "## first\ntext", "a\n```\n- c\n```", "a\n#tag"] {
        assert_eq!(findings(content).iter().filter(|f| f.reason == Reason::Cut).count(), 0, "{content:?}");
    }
}
