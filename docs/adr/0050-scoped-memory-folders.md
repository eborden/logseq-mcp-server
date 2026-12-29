# Scope memories into a global folder and one folder per project

## Context

Memories share one flat namespace ([ADR-0047 (memory-tool-kind)](0047-memory-tool-kind.md)). The server does not know which project a session is in, so a fact about one codebase is listed in every other project's sessions, and the server instructions tell the model to view all of `/memories` before a task. A memory list in the instructions (#927) has little room, which other projects' entries would use up. The issue is #954.

| Where the scope lives | Pros | Cons / cost |
|---|---|---|
| Folders: `global/` and `projects/<name>/` under the namespace | `view` already lists by path, two projects can reuse a name, and `rename` moves a memory between scopes | Memories outside the two folders are not read by default, and a move rewrites links |
| A `memory-project` property | A change of scope is no move | Names collide across projects, and `view` needs a filter |
| A namespace per project in the config | No server logic | One config serves every project, so it can't vary by session |
| Keep it flat | Nothing to build | The problem stays |

Claude Code sets `CLAUDE_PROJECT_DIR` in the environment of the MCP servers it starts. A probe on Claude Code 2.1.358 (#954), with a server given by `--mcp-config` and with a plugin's server, found that it holds the directory the session was started in, as is. From a subdirectory of a repository it is the subdirectory, and from a git worktree it is the worktree, whether the user made the worktree or Claude Code did. Outside a repository it is the directory. So the variable alone does not name a project: each worktree would get its own scope, and what was saved in a throwaway one would be lost with it. Claude Code's own auto memory is per repository, shared by its worktrees and subdirectories.

| How to find the repository | Pros | Cons / cost |
|---|---|---|
| Read the `.git` entry | One small file at most, and nothing runs | A first read of a file in the project directory |
| Run `git` | git resolves every layout | Runs a program that must be installed, and that reads the repository's own config |
| Take the folder name of the variable as is | No file read | A scope per worktree and per subdirectory |
| A project name in the config | Exact | One config serves every project |

[ADR-0039 (check-links-reads-before-and-after-from-files)](0039-check-links-reads-before-and-after-from-files.md) bounds a file read with allow-listed directories, because the caller names the path and the result quotes the text. Neither holds for `.git`: the host names the directory, the file name is fixed, and only a folder name comes out of it.

## Decision

This adds to ADR-0047 and amends it where said. ADR-0047 is accepted and is not edited here. All of it applies only with a `memory` section in the config.

**1. Two folders.** A memory about the user goes under `/memories/global/`, and one about a project under `/memories/projects/<name>/`. They are the pages under `<namespace>/global/` and `<namespace>/projects/<name>/`, by ADR-0047's path mapping. The **scope paths** are `/memories/global`, `/memories/projects` and `/memories/projects/<name>`, and no deeper path. Scopes are a convention for what gets read, not a boundary: every session can read and write every path, and no write is refused for lying outside the two folders.

**2. The project directory.** `CLAUDE_PROJECT_DIR` is read once at startup, with the rest of the environment. Unset, empty, not absolute or not a directory means no project, and none of these stops the server from starting. Without the variable the server does not guess from its working directory, which the MCP client picks.

**3. The repository.** The server looks for a `.git` entry in that directory, then in each parent, and takes the first. It stops before the home directory, so a dotfiles repository there does not become every project's name.

- A `.git` directory: the project folder is the one that holds it.
- A `.git` file whose `gitdir:` path, read relative to its folder, is `<main>/.git/worktrees/<id>`: the project folder is `<main>`, so a worktree shares its repository's scope.
- Any other `.git` file (a submodule, a separate git directory, a bare repository's worktree, or a file that can't be read): the folder that holds it.
- No `.git`: the directory itself.

If the project folder is the home directory or the filesystem root, there is no project.

The server reads at most one file for this: that `.git`, only when it is a regular file, and at most 4 KiB of it. Only its `gitdir:` line is used, to take a folder name. Nothing it points at is opened, no program is run, and neither the path, the name nor the file's text is logged ([ADR-0004 (stderr-only-logging)](0004-stderr-only-logging.md)).

**4. The name.** It is the project folder's name made to fit a path segment: ASCII letters are lowercased, each run of characters that are not ASCII letters or digits becomes one `-` (a run that is a single `_` stays `_`), joiners at either end are dropped, and it is cut to at most 40 characters with no joiner left at the end. So `Project Atlas` is `project-atlas` and `atlas.v2` is `atlas-v2`. An empty result means no project.

**5. `view`.**

- A view of `/memories/projects/<name>` also lists the memories under `/memories/global`. `logseq_memory_view` gains an optional boolean `include_global`, default `true`, and `false` lists the project alone. This adds `include_global` to the `logseq_memory_view` row of ADR-0047's table.
- `include_global` with any other path is an `InvalidParameter`. A cursor carries it.
- The one list stays in page-name order, so global memories come first, and each entry has its own path.
- It depends only on the path, not on the session's project. It takes no call per memory, and at most one call more than a view of another path.
- A view of a scope path with no memory page on it and nothing to list is an empty list. This amends the `view` row of ADR-0047 point 5, which makes a missing path, or a page that is not a memory, an error. LogSeq makes a page for each namespace parent and keeps it, so such a page is there once a folder has been used, and at a scope path an unmarked page is passed over, with or without memories under it. A memory page at a scope path is viewed as any memory is. Every other path keeps ADR-0047's errors.

**6. The instructions.** With a project name they tell the model to view `/memories/projects/<name>` before a task, which lists the global memories too, to save facts about the user under `global`, and to save facts about the codebase under the project. Without one they name only `global`. They, and the guide resource that holds them, then depend on the environment as well as the config. With the longest name they stay under 2,048 characters, where Claude Code before v2.1.296 cuts them.

**7. Listing in the instructions.** A memory list there (#927), if built, holds only the global memories and the current project's.

**8. No other change.** Tool names, the write tools and `/memories` are as they were: `/memories` still lists everything.

## Consequences

- Easier: one view before a task reads what bears on it, and other projects' facts stay out of the session.
- `include_global` is a parameter Anthropic's memory tool does not have. It counts against the memory tools' 6,000-character budget, which has little room left.
- A view of a `/memories/projects/<name>` path that was valid before now lists the global memories too.
- Two repositories with the same folder name share a scope, as do names that differ only in what point 4 drops. Renaming the folder leaves its memories under the old name. An override is a later change if either happens.
- A bare repository's worktrees and `--separate-git-dir` checkouts are named for their own folder, so they do not share a scope.
- The name is settled at startup. A session that moves to another repository keeps the first one.
- A host that does not set the variable gets only the global scope.
- The server reads a file in the project directory, which it did not before.
- The folder name, reduced by point 4 to lowercase words and digits, reaches the model in the instructions.
- Memories outside the two folders, those saved before this included, are listed by `/memories` and are in no scope until renamed. `rename` refuses one that a page other than a memory links to.

## Status

proposed

Date: 2026-12-29

## Mechanical enforcement

none-yet: #955 (tests a project folder view with and without `include_global`, the empty scope paths, and the errors elsewhere)
none-yet: #956 (tests the project name from each kind of directory, and the instructions with and without it)
reviewer: a change to which scopes a `view` lists, to how the project is found, or a second file read for it, needs its own ADR
