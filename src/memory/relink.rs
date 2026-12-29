//! What LogSeq's `renamePage` does to a block's text (probed in #923, `docs/logseq-behaviour.md`, "renamePage"), so that
//! a rename goes ahead only when every mention on a memory page is one it rewrites. It rewrites `[[title]]` as the page's
//! title is written, and `#name` in any case that stands after a blank or at the start of the block and before nothing
//! but `.` and `,` and then a blank or the end. Every other mention stays, and goes on naming the old page.

/// Where `text` mentions the page `name`: the name, in lowercase text, not as part of a longer one.
fn mentions_in<'a>(text: &'a str, name: &'a str) -> impl Iterator<Item = (&'a str, &'a str)> {
    text.match_indices(name).filter_map(move |(at, _)| {
        let (before, after) = (&text[..at], &text[at + name.len()..]);
        let part = |c: char| c.is_alphanumeric() || matches!(c, '-' | '_');
        let longer_before = before.chars().next_back().is_some_and(|c| part(c) || c == '/');
        let mut next = after.chars();
        let longer_after = match next.next() {
            Some('/') => next.next().is_some_and(part),
            first => first.is_some_and(part),
        };
        (!longer_before && !longer_after).then_some((before, after))
    })
}

/// Whether `content` mentions the page `name`, which is lowercase.
pub(super) fn mentions(content: &str, name: &str) -> bool {
    mentions_in(&content.to_lowercase(), name).next().is_some()
}

/// Whether renaming the page `name` (its title written `title`) rewrites every mention of it in `content`, and there is
/// at least one: a block that names the page in none of the two forms would go on naming it.
pub(super) fn rewrites_all(content: &str, name: &str, title: &str) -> bool {
    let link = format!("[[{title}]]");
    let links = content.matches(&link).count();
    // a mark that is no blank, so a tag that touches a link stays one LogSeq does not rewrite
    let rest = content.replace(&link, "\u{1}").to_lowercase();
    let mut tags = 0;
    for (before, after) in mentions_in(&rest, name) {
        let blank = |c: char| c.is_ascii_whitespace();
        let opens = before.strip_suffix('#').is_some_and(|before| before.chars().next_back().is_none_or(blank));
        let closes = after.trim_start_matches(['.', ',']).chars().next().is_none_or(blank);
        if !(opens && closes) {
            return false;
        }
        tags += 1;
    }
    links + tags > 0
}

#[cfg(test)]
mod tests {
    use super::*;

    const NAME: &str = "agent/memories/alice";

    fn all(content: &str) -> bool {
        rewrites_all(content, NAME, NAME)
    }

    /// Each form the probe saw rewritten.
    #[test]
    fn a_link_and_a_tag_set_off_by_blanks_are_rewritten() {
        for content in [
            "[[agent/memories/alice]]",
            "see [[agent/memories/alice]][[agent/memories/alice]] `[[agent/memories/alice]]`",
            "#[[agent/memories/alice]]",
            "[label]([[agent/memories/alice]])",
            "{{embed [[agent/memories/alice]]}}",
            "see-also:: [[agent/memories/alice]]",
            "#agent/memories/alice #Agent/Memories/Alice",
            "x\n#agent/memories/alice\ny",
            "#agent/memories/alice\tz",
            "a #agent/memories/alice., b",
            "#agent/memories/alice..",
            "key-z:: #agent/memories/alice",
            // a longer name is another page
            "[[agent/memories/alice]] and #agent/memories/alice-2, [[agent/memories/alice_b]] x/agent/memories/alice",
        ] {
            assert!(all(content), "{content:?}");
        }
    }

    /// Each form the probe saw left as written, though LogSeq counts it a reference.
    #[test]
    fn every_other_mention_is_one_that_stays() {
        for content in [
            "[[Agent/Memories/Alice]]",
            "[[ agent/memories/alice ]]",
            "[[agent/memories/alice/]]",
            "[[agent/memories/alice][desc]]",
            "reviewers:: agent/memories/alice, bob",
            "tags:: agent/memories/alice",
            "#agent/memories/alice!",
            "#agent/memories/alice: x",
            "#agent/memories/alice.x",
            "(#agent/memories/alice)",
            "x,#agent/memories/alice",
            "#agent/memories/alice\u{a0}x",
            "[[agent/memories/alice]]#agent/memories/alice",
            "#agent/memories/alice[[agent/memories/alice]]",
            "[[agent/memories/alice]] and agent/memories/alice",
            "[[agent/memories/alice]] `agent/memories/alice`",
        ] {
            assert!(!all(content), "{content:?}");
        }
        // no mention in the two forms at all
        assert!(!all(""));
        assert!(!all("an alias of it"));
        // the Kelvin sign is a k to LogSeq and to this
        assert!(!rewrites_all("[[agent/memories/\u{212A}]]", "agent/memories/k", "agent/memories/k"));
    }

    #[test]
    fn a_title_written_with_capitals_is_the_one_a_link_is_rewritten_by() {
        assert!(rewrites_all("[[Agent/Memories/Alice]]", NAME, "Agent/Memories/Alice"));
        assert!(!rewrites_all("[[agent/memories/alice]]", NAME, "Agent/Memories/Alice"));
    }

    #[test]
    fn a_mention_is_the_name_and_not_part_of_a_longer_one() {
        for content in ["agent/memories/alice", "[[Agent/Memories/ALICE]]", "(agent/memories/alice)", "agent/memories/alice/."] {
            assert!(mentions(content, NAME), "{content:?}");
        }
        for content in ["", "agent/memories/alice-2", "agent/memories/alices", "agent/memories/alice/b", "x/agent/memories/alice", "xagent/memories/alice"] {
            assert!(!mentions(content, NAME), "{content:?}");
        }
    }
}
