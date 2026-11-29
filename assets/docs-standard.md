# Documentation Standard, version 1

This text is what the documentation mode asks for and checks. The four kinds of pages follow Diátaxis
(https://diataxis.fr), the changelog follows Keep a Changelog (https://keepachangelog.com).

## 1. Principles

- A change is complete only when the documentation matches it.
- One fact lives in one place. Other pages link to it.
- Write for a reader who has the repository and nothing else.
- Documentation is written in English.
- Files committed to a repository never mention the tools that wrote them.

## 2. Layout

The standard applies to one git repository.

```
README.md            overview and links into docs/
CHANGELOG.md         what changed, by version
docs/
  .docs.toml         settings of this standard
  README.md          index, generated from page front matter
  how-to/            how to get one thing done
  reference/         facts: configuration, commands, keys, API
  explanation/       how it works and why
  tutorials/         optional, add only when a first run needs a lesson
  images/            pictures used by pages
```

A directory exists only when it has a page. File names are lowercase with hyphens: `sync-sessions.md`.

Internal material (drafts, notes, plans, state maps) does not belong in `docs/`.

## 3. Front matter

Every page except `docs/README.md` starts with:

```yaml
---
title: Sync sessions between computers
kind: explanation        # how-to | reference | explanation | tutorial
summary: How transcripts travel between computers and what protects them.
covers:                  # source paths this page describes, globs allowed
  - src/sync.rs
  - server/**
---
```

- `title` equals the only H1 of the page.
- `kind` matches the directory.
- `summary` is one sentence. The index shows it.
- `covers` may be empty only for pages that describe no particular code, such as a project-wide explanation.

## 4. Page templates

### How-to

```
# <Verb + object>
<One sentence: when you need this.>
## Before you start        (only if there is something to prepare)
## Steps                   numbered, one action per step
## Check the result
## If it does not work     (only for known failures)
```

### Reference

```
# <Name of the thing>
<One sentence: what this lists.>
## <Group>                 tables or definition lists, same order as in the product
```

No advice and no reasoning here. Link to an explanation instead.

### Explanation

```
# <Topic>
<One paragraph: the question this page answers.>
## How it works
## Why it is this way      decisions, trade-offs, rejected options
## Limits
```

### Tutorial

```
# <What the reader will have built>
## What you need
## <Step headings>         every step ends with something the reader can see
## Next
```

## 5. README.md

At most 100 lines, in this order:

1. Name.
2. One sentence: what it is and for whom.
3. One screenshot, with light and dark variants through `<picture>`. Optional.
4. Install.
5. Quick start, at most 15 lines of commands.
6. Documentation: a link to `docs/README.md` and to the most used pages.
7. License.

At most three badges. Everything longer moves to `docs/`.

## 6. CHANGELOG.md

Follow Keep a Changelog. Record every change a user of the project can notice under `## [Unreleased]`, in one of
`Added`, `Changed`, `Fixed`, `Removed`, `Security`, `Deprecated`.

## 7. Style

- Sentence case in headings. No emoji in headings.
- Address the reader as "you". Use the imperative in steps.
- Short sentences. No "simply", "just", "easy" or "obviously".
- Code blocks name their language and can be copied as a whole.
- Links inside the repository are relative.
- A page longer than 300 lines is split.

## 8. When a change needs documentation

Every change to a file that is not ignored in `.docs.toml` needs one of two things:

1. an update of each page whose `covers` matches the file, or a new page that covers it; or
2. a recorded reason why no documentation is needed.

A reason names the files and says why the reader's knowledge does not change. Valid examples:

- "Formatting only, no change in behavior."
- "Fixed a typo in a code comment."
- "Renamed a private function; no page names it."

Not valid: "Small change", "Not needed", "Will document later".

## 9. docs/.docs.toml

```toml
standard = 1
ignore = ["target/**", "node_modules/**", "vendor/**", "**/*.lock", "**/tests/**", ".github/**"]
```

## 10. What is checked and what is not

Checked automatically:

| id | rule |
|----|------|
| C1 | every changed file has its covering pages updated, or a recorded reason |
| C2 | every changed file is covered by a page, ignored, or has a recorded reason |
| C3 | front matter is present and valid, `title` equals the H1 |
| C4 | relative links and images in `README.md` and `docs/` exist |
| C5 | `README.md` is at most 100 lines and links to `docs/README.md` |
| C6 | every `covers` pattern matches at least one file |

`docs/README.md` is generated, so it is not checked by hand.

Not checked: whether the text is true, complete and well written, whether the changelog entry is there, and whether a
reason is honest. Reasons are shown to the owner. A passing check means the pages were touched, not that they are right.
