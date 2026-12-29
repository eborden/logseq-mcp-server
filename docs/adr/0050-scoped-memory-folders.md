# Scope memories into a global folder and one folder per project

## Context

Memories share one flat namespace ([ADR-0047 (memory-tool-kind)](0047-memory-tool-kind.md)). The server does not know which project a session is in, so a fact about one project is listed in every other project's sessions, and the server instructions tell the model to view all of `/memories` before a task. A memory list in the instructions (#927) has little room, which other projects' entries would use up. The issue is #954.

| Where the scope lives | Pros | Cons / cost |
|---|---|---|
| Folders: `global/` and `projects/<name>/` under the namespace | `view` already lists by path, two projects can reuse a name, and `rename` moves a memory between scopes | Memories outside the two folders are not read by default, and a move rewrites links |
| A `memory-project` property | A change of scope is no move | Names collide across projects, and `view` needs a filter |
| A namespace per project in the config | No server logic | One config serves every project, so it can't vary by session |
| Keep it flat | Nothing to build | The problem stays |

Claude Code sets `CLAUDE_PROJECT_DIR` in the environment of the MCP servers it starts. A probe on Claude Code 2.1.358 (#954), with a server given by `--mcp-config` and with a plugin's server, found that it holds the directory the session was started in, as is. From a subdirectory of a repository it is the subdirectory, and from a git worktree it is the worktree, whether the user made the worktree or Claude Code did. Outside a repository it is the directory. So the variable alone does not name a project: each worktree would get its own scope, and what was saved in a throwaway one would be lost with it. Claude Code's own auto memory is per repository, shared by its worktrees and subdirectories. A project need not be a repository: a folder of notes or documents is one too.

| How to find the repository | Pros | Cons / cost |
|---|---|---|
| Read the `.git` entry | One small file at most, and nothing runs | A first read of a file in the project directory |
| Run `git` | git resolves every layout | Runs a program that must be installed, and that reads the repository's own config |
| Take the variable as is | No file read | A scope per worktree and per subdirectory |
| A project name in the config | Exact | One config serves every project |

| What the name is made from | Pros | Cons / cost |
|---|---|---|
| The path from the home directory | Two folders of the same name keep their own scopes | Longer, differs between machines that lay folders out differently, and carries the folder structure |
| The folder's own name | Short, and the same on every machine | Folders of the same name (`docs`, `notes`) share a scope |

The maintainer chose the path (2026-12-29).

[ADR-0039 (check-links-reads-before-and-after-from-files)](0039-check-links-reads-before-and-after-from-files.md) bounds a file read with allow-listed directories, because the caller names the path and the result quotes the text. Neither holds for `.git`: the host names the directory, the file name is fixed, and only a path, reduced to a name by point 4, comes out of it.

## Decision

This adds to ADR-0047 and amends it where said. ADR-0047 is accepted and is not edited here. All of it applies only with a `memory` section in the config.

**1. Two folders.** A memory about the user goes under `/memories/global/`, and one about a project under `/memories/projects/<name>/`. They are the pages under `<namespace>/global/` and `<namespace>/projects/<name>/`, by ADR-0047's path mapping. The **scope paths** are `/memories/global`, `/memories/projects` and `/memories/projects/<name>`, and no deeper path. Scopes are a convention for what gets read, not a boundary: every session can read and write every path, and no write is refused for lying outside the two folders.

**2. The project directory.** A project is the directory a session is started in, or the git repository around it. It need not be a repository. `CLAUDE_PROJECT_DIR` is read once at startup, with the rest of the environment. Unset, empty, not absolute or not a directory means no project, and none of these stops the server from starting. Without the variable the server does not guess from its working directory, which the MCP client picks. The directory and the home directory are both taken with symbolic links resolved (a home directory that can't be resolved is taken as written), so the stop of point 3 does not depend on how either path is spelled.

**3. The project folder.** The server looks for a `.git` entry in that directory, then in each parent, and takes the first. It stops before the home directory, so a dotfiles repository there does not turn every folder under home into one project. With no `.git`, the project folder is the directory itself. Otherwise:

- A `.git` directory, or a `.git` that is a symbolic link: the folder that holds it. The link is not followed.
- A `.git` regular file with a `gitdir:` line: a relative path is joined to the folder that holds the file, and the result is normalised as text (`.` and `..` resolved, no filesystem call). Then the first of these that fits decides:
  - A component is `.git` or `.bare`: the folder above the first such one. So `<main>/.git/worktrees/<id>` gives `<main>`, a submodule's `<super>/.git/modules/<name>` gives `<super>`, and `atlas/.bare/worktrees/<id>` gives `atlas`.
  - A component is `<name>.git`: the path up to the last such one, without the `.git`.
  - Otherwise (a separate git directory, or a layout not listed): the folder that holds the file.
- Anything else (a `.git` file that can't be read, has no `gitdir:` line or is over 4 KiB, or a `.git` that is neither file, directory nor link): the folder that holds it.

If the project folder is the home directory or the filesystem root, there is no project.

The server opens at most one file for this: that `.git`, only when it is a regular file and not a link, and at most 4 KiB of it. Only its `gitdir:` line is used, to find the project folder. Nothing it points at is opened or looked up, no program is run, and neither the path, the name nor the file's text is logged ([ADR-0004 (stderr-only-logging)](0004-stderr-only-logging.md)). The whole lookup, point 2 included, is given 2 seconds, so a stuck mount can't hold up startup: past that there is no project.

**4. The name.** It is the project folder's path from the home directory, made to fit one path segment:

1. Take the path from the home directory to the project folder, its parts joined by `/`. A folder outside the home directory (or any folder, when there is no home directory) takes its whole path from the root instead, leading `/` included, and its name starts with `root_`.
2. Lowercase the ASCII letters, turn each run of characters that are not ASCII letters or digits (`/` and `_` among them) into one `-`, and drop joiners at either end. Nothing left means no project.
3. A name over 64 characters, `root_` included, is replaced by its last 55 characters (less any joiner at the front), then `_` and the first 8 hex digits of the FNV-1a 64-bit hash of the uncut path of step 1, so two long paths with the same ending keep their own scopes.

`_` comes only from the server, after `root` or before a hash, so a folder outside home or a cut name is never taken for another folder's path under home. With made-up folders:

| Project folder | Name |
|---|---|
| `~/work/project-atlas`, a repository, or any directory or worktree of it | `work-project-atlas` |
| `~/notes/Atlas Planning`, not a repository | `notes-atlas-planning` |
| `/srv/atlas.v2` | `root_srv-atlas-v2` |
| `~/work/clients/example-org/research-and-development/platform/project-atlas-service` | `research-and-development-platform-project-atlas-service_159db8a6` |
| `~/work/clients/sample-org/research-and-development/platform/project-atlas-service` | `research-and-development-platform-project-atlas-service_d54fa353` |

**5. `view`.**

- A view of `/memories/projects/<name>` also lists the memories at and under `/memories/global`. `logseq_memory_view` gains an optional boolean `include_global`, default `true`, and `false` lists the project alone. This adds `include_global` to the `logseq_memory_view` row of ADR-0047's table.
- `include_global` with any other path is an `InvalidParameter`. A cursor carries it.
- The one list stays in page-name order, so global memories come first, and each entry has its own path.
- `totals.memories` is one count of the listed memories of both folders. This amends the wording of [ADR-0049 (memory-view-returns-markdown)](0049-memory-view-returns-markdown.md) point 2 for such a view: the counts line says `2 memories`, not `2 memories under it`, since the global ones are not under the path, and the `namespace:` line is there when at least one memory is listed.
- It depends only on the path, not on the session's project. A view takes at most 4 calls, one more than the 3 of today, and none per memory: one query reads the first blocks of both folders' memories.
- A view of a scope path with no memory page on it and nothing to list is an empty list. This amends the `view` row of ADR-0047 point 5, which makes a missing path, or a page that is not a memory, an error. LogSeq makes a page for each namespace parent and keeps it, so such a page is there once a folder has been used, and at a scope path an unmarked page is passed over, with or without memories under it. A memory page at a scope path is viewed as any memory is. Every other path keeps ADR-0047's errors.

**6. The instructions.** With a project name they tell the model to view `/memories/projects/<name>` before a task, which lists the global memories too, to save facts about the user under `global`, and to save facts about the project under it. Without one they name only `global`, and say to save every fact there, one about a project naming that project in its description. They, and the guide resource that holds them, then depend on the environment as well as the config. With the longest name they stay under 2,048 characters, where Claude Code before v2.1.296 cuts them.

**7. Listing in the instructions.** A memory list there (#927), if built, holds only the global memories and the current project's.

**8. No other change.** Tool names, the write tools and `/memories` are as they were: `/memories` still lists everything.

## Consequences

- Easier: one view before a task reads what bears on it, and other projects' facts stay out of the session.
- `include_global` is a parameter Anthropic's memory tool does not have. It counts against the memory tools' 6,000-character budget, which has little room left.
- A view of a `/memories/projects/<name>` path that was valid before now lists the global memories too.
- Global memories come first, so a large `global` folder can fill the first page, and the project's are then read with `nextCursor`.
- The name follows the folder's place. Moving or renaming the project, or a folder above it, leaves its memories under the old name, and so does a second machine that keeps the project elsewhere, though the graph is synced between them. They stay listed by `/memories`, and `rename` moves them.
- Paths that differ only in what point 4 drops share a scope: `work/atlas` and `work-atlas`, letter case, or letters outside ASCII. A name of 64 characters or fewer carries no hash to tell them apart.
- A submodule shares its superproject's scope. A worktree in a layout point 3 does not list, or one whose `.git` file can't be read, gets a scope of its own.
- More of the file system reaches the model, in the instructions, and the graph, in page names that travel with any sync or git remote: the names of the folders above the project, which can name an employer or a client. A folder outside home can carry another user's name or a volume's.
- A `.git` file's content decides the name and is not checked. One in an unpacked archive or a copied folder (git does not track `.git`, so a clone can't bring one) can name any project: the session is told to read that project's memories and to save there, and what it saves shows up in the real project later. It can also put up to 64 characters of hyphenated words into the server instructions. Scopes are no boundary.
- A lookup that times out, on a slow mount, leaves the session with the global scope alone.
- The name is settled at startup. A session that moves to another repository keeps the first one.
- A host that does not set the variable gets only the global scope, where facts about different projects mix as before.
- The server reads a file in the project directory, which it did not before.
- Memories outside the two folders, those saved before this included, are listed by `/memories` and are in no scope until renamed. `rename` refuses one that a page other than a memory links to.

## Status

accepted

Date: 2026-12-29

## Mechanical enforcement

test: `tests/memory_view_calls.rs` (a project folder view with and without `include_global`, its call count, the empty scope paths, and the errors elsewhere)
test: `tests/parity.rs` (compares byte for byte the recorded results of those views in `tests/data/parity/memory-view.json`)
test: `tests/project_name.rs` (the project folder from each kind of directory and `.git` entry, the name rule with a cut name, and a started server's instructions with and without a project, with nothing of it on stderr)
reviewer: a change to which scopes a `view` lists, to how the project is found or named, or a second file read for it, needs its own ADR
