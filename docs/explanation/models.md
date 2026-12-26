---
title: Model providers and Fuck Claude
kind: explanation
summary: How each project's sessions talk to Claude, GLM, MiniMax, DeepSeek or Amazon Bedrock, and how the optional Fuck Claude program replaces Claude Code.
covers:
  - src/models.rs
  - src/bedrock_route.rs
  - src/fclaude.rs
---

# Model providers and Fuck Claude

This page answers two questions. First, how a project's sessions reach models other than Claude: GLM (Z.ai),
MiniMax, DeepSeek or Amazon Bedrock. Second, what happens when you let Pult start sessions through Fuck Claude, an experimental
stand-in for the `claude` program. To connect a provider step by step, see
[Use another model provider](../how-to/use-another-model-provider.md).

## How it works

### One provider per project

Every project, and every subproject, has its own provider: `claude`, `glm`, `minimax`, `deepseek` or `bedrock`. A project
without a choice uses Claude. The choice is stored with the project in Pult's `state.json` together with the time it
was made. It travels to your other computers in the shared project snapshot, and the later choice wins (see
[Sync](sync.md)).

Pult never points Claude Code's own `~/.claude/settings.json` at another provider. Instead, every session starts with
a `--settings` value that Pult builds at each start:

| Provider | `--settings` value |
|----------|--------------------|
| Claude | inline JSON with the shared-checkout setting only (`worktree.bgIsolation: none`) |
| GLM | `glm-session.json` in Pult's data folder |
| MiniMax | `minimax-session.json` in Pult's data folder |
| DeepSeek | `deepseek-session.json` in Pult's data folder |
| Amazon Bedrock | `bedrock-session.json` in Pult's data folder; for another maker's model it points at Pult's local address |

Each provider file holds the shared-checkout setting and an `env` block. The files are written with mode 600,
because they hold the key. The [documentation mode](documentation-mode.md) adds its hooks on top of this value.

The variables each file sets:

| Variable | GLM | MiniMax | DeepSeek |
|----------|-----|---------|----------|
| `ANTHROPIC_BASE_URL` | `https://api.z.ai/api/anthropic` (International) or `https://open.bigmodel.cn/api/anthropic` (China) | `https://api.minimax.io/anthropic` | `https://api.deepseek.com/anthropic` |
| `ANTHROPIC_AUTH_TOKEN` | your key | your key | your key |
| `ANTHROPIC_MODEL` | — | `MiniMax-M4[1m]` | `deepseek-flash[1m]` |
| `ANTHROPIC_DEFAULT_OPUS_MODEL` | main model + `[1m]` | `MiniMax-M4[1m]` | `deepseek-flash[1m]` |
| `ANTHROPIC_DEFAULT_SONNET_MODEL` | main model + `[1m]` | `MiniMax-M4[1m]` | `deepseek-flash[1m]` |
| `ANTHROPIC_DEFAULT_HAIKU_MODEL` | light model + `[1m]` | `MiniMax-M4[1m]` | `deepseek-flash` |
| `CLAUDE_CODE_SUBAGENT_MODEL` | — | — | `deepseek-flash` |
| `CLAUDE_CODE_AUTO_COMPACT_WINDOW` | `1000000` | `1000000` | `1000000` |
| `CLAUDE_CODE_MAX_CONTEXT_TOKENS` | `1000000` | — | — |
| `CLAUDE_CODE_SIMPLE_SYSTEM_PROMPT` | `0` | — | — |
| `API_TIMEOUT_MS` | `3000000` | `3000000` | `3000000` |
| `CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC` | `1` | `1` | `1` |
| `DISABLE_TELEMETRY` | `1` | `1` | `1` |

The `[1m]` suffix tells Claude Code to use a context window of one million tokens. GLM's main and light models are
picked from a fixed list: `glm-5.4`, `glm-5.3-flash`, `glm-5.3`, `glm-5.2`, `glm-5.1`, `glm-5`, `glm-5-turbo`,
`glm-4.7`, `glm-4.5-air`. Both default to `glm-5.3-flash`. MiniMax and DeepSeek have one model each, so there is
nothing to choose.

Compaction waits for the whole one-million-token window for every provider, the same as Claude's. MiniMax's and
DeepSeek's own pages suggest smaller values (`524288`, `786432`), but Claude Code measures the context against that
value: a conversation at half of Claude's window showed as full and was compacted the moment its project moved to
MiniMax. Both models accept requests past those values.

The effort level is not set for any provider. MiniMax's and DeepSeek's pages suggest `CLAUDE_CODE_EFFORT_LEVEL=max`,
but that variable overrides `/effort` and the effort in Claude Code's settings, so the effort you choose would be put
back to the maximum.

Claude counts about twice as many tokens as GLM, MiniMax and DeepSeek for the same conversation. Right after a switch,
Claude Code still shows the count of the last answer, so a project that moves from another provider to Claude at more
than half the window is compacted at its first answer on Claude: in Claude's count it no longer fits.

### Amazon Bedrock

Bedrock is Claude through a company's AWS account. Its file turns on Claude Code's own Bedrock mode instead of
pointing it at another address:

| Variable | Value |
|----------|-------|
| `CLAUDE_CODE_USE_BEDROCK` | `1` |
| `AWS_REGION` | the region chosen in Settings → Models, `eu-central-1` by default |
| `AWS_BEARER_TOKEN_BEDROCK` | your Bedrock API key |
| `ANTHROPIC_MODEL`, `ANTHROPIC_DEFAULT_OPUS_MODEL`, `ANTHROPIC_DEFAULT_SONNET_MODEL` | the main model |
| `ANTHROPIC_DEFAULT_HAIKU_MODEL`, `CLAUDE_CODE_SUBAGENT_MODEL` | the light model |

The main and light models are chosen from the Claude models AWS lists for the key in that region. Pult asks
`bedrock.<region>.amazonaws.com` for the Anthropic foundation models and the system inference profiles, both free,
and names each model by the profile it is called through: the region's own (`eu.` in Europe), else `global.`
(Fable has only that), else the model itself. Models AWS is retiring are marked and listed last. Until AWS has
answered, a list of the models known on 20.12.2026 is used. The main model defaults to Claude Sonnet 5 and the light
one to Claude Haiku 5.5.

AWS can list a model the account cannot use: without a Marketplace subscription or a payment method for it ("Model
access is denied"), when it is "not available for this account", or before the Anthropic use case form is filled in.
So when the key is saved, and then once a day while Pult runs, every listed model gets a request of at most 16 tokens
(a closed model costs nothing; four at a time; "too many requests" is asked again and, if it stays, leaves the mark as
it was). The models the account can't use are marked in `models.json` and shown greyed out, last in their section,
"closed in AWS"; they cannot be chosen. A model is also checked when you choose it. A chosen model that turns out
closed stays chosen, and the row says that sessions with it won't start until the company's AWS administrator
enables it. With no model chosen, Pult takes the first model the account can use.

Fuck Claude does not speak to Claude Code's Bedrock mode. A Bedrock project on a Claude model starts its sessions
through Claude Code even when Fuck Claude is on, and the session panel says so.

### Bedrock's other models, through Pult's local address

Bedrock also serves models of other makers: GLM, Kimi, Qwen, MiniMax, Devstral, Grok, GPT and others. AWS answers for
them only in OpenAI's Chat Completions format (`bedrock-runtime.<region>.amazonaws.com/openai/v1/chat/completions`),
while Claude Code speaks only Anthropic's Messages format, and AWS's Anthropic route refuses these models. So Pult
bridges the two on this computer, the way GLM and DeepSeek do on their own servers:

1. The first time such a session starts, Pult opens an address on `127.0.0.1` with a port the system chooses and a
   random token.
2. The session's file sets `ANTHROPIC_BASE_URL` to that address, `ANTHROPIC_AUTH_TOKEN` to the token, the main and
   light models, and `CLAUDE_CODE_USE_BEDROCK=0`. The company's key is not in it.
3. Each request is translated with `anyllm_translate` (MIT), sent to AWS with the key and region from `models.json`,
   and the answer, streamed or not, is translated back: text, tool calls and their results, the token count.

The address answers only requests that carry the token, and lives as long as Pult, as the sessions do. Two habits of
AWS are smoothed over before translating: empty text pieces, which would otherwise open a text block in the middle of
a tool call, and the token count that arrives after the end of the answer. Reasoning a model writes into the text
between `<reasoning>` tags (MiniMax) is cut out.

The menu offers these models when AWS marks them as served in Chat Completions (`openAiChatCompletions`) and either
serves them directly or has an inference profile for them (`global.` for most). The main model's menu has two
sections, "Claude — through Bedrock mode" and "Other models — through Pult"; the light model is always of the main
model's kind, because one session goes either one way or the other. Choosing another kind of main model makes the
light model the main model itself. Such a model is checked with a request of at most 16 tokens in OpenAI's format.

Sessions on these models are an ordinary `ANTHROPIC_BASE_URL`, so they start through Fuck Claude when it is on.

### Keys

Keys, the GLM plan and the GLM models live in `models.json` in Pult's data folder, mode 600. Pult checks a key when
you save it, in the background:

| Provider | How the key is checked |
|----------|------------------------|
| GLM | the list of models at the plan's address is asked for with the key |
| MiniMax | the list of models is asked for; if it answers, a request of at most 16 tokens is sent |
| DeepSeek | the account balance is asked for with the key; this costs nothing |
| Amazon Bedrock | the region's list of models is asked for with the key (free); if it answers, the light and the main model each get a request of at most 16 tokens |

A key that is refused (HTTP 401 or 403) is not kept. For MiniMax and DeepSeek, a key that works but has nothing to
pay with (MiniMax answers 402, DeepSeek reports `is_available: false`) is not kept either. When the provider does not
answer, the key is kept and the row says it could not be reached. For Bedrock, a refused key may also be one for
another region, so the row says to check the region; changing the region checks the key again.

Two keys can be taken over without typing them:

- If Pult has no GLM key and the `@z_ai/coding-helper` utility saved one in `~/.chelper/config.yaml`, Pult takes that
  key and its plan once, at launch. After you disconnect GLM in Pult, the utility's key is no longer taken.
- If Pult has no MiniMax key and `~/.claude/settings.json` points `ANTHROPIC_BASE_URL` at MiniMax, Pult takes the key
  from that file.

Neither file is changed.

### Switching a project

You switch a project in the session panel's **Models** row or with the command palette (⌘K). What happens depends on
the session:

- A running session restarts at once on the new provider. If a turn is in progress, Pult asks first, because the turn
  stops. The conversation is kept.
- A paused session, or one open on another computer, gets the new provider when it starts here.

A provider without a key cannot be chosen. Pult opens Settings → Models and says which key is missing.

When Bedrock is connected, the **Models** menu lists its models by name, each marked "(Bedrock)", in place of a plain
**Bedrock** item; the menu has a search field. Choosing one moves the project to Bedrock with that main model, in the
same way as choosing a provider. The light model follows the main model's kind: another maker's main model brings the
light one along when it was Claude, and the other way round. The main model is one setting for the computer, so every
project on Bedrock uses it; a running session of another Bedrock project gets it at its next restart.

On `--resume`, Claude Code goes back to the model of the conversation's last answer. After a project changes
provider, that model may belong to the other provider. When it does, Pult adds `--model`: for Claude, the `model`
from `~/.claude/settings.json`, or `opus` if none is set; for the other providers, Bedrock included, `opus`, which their
settings turn into their own model. A Bedrock model is told apart by its id (`eu.anthropic.claude-…`,
`global.anthropic.claude-…`). See [Sessions](sessions.md) for how sessions start and restart.

Changing a key, the GLM plan or a GLM model rewrites the provider files at once. Sessions read them when they start,
so a running session picks up the change at its next restart.

### Disconnecting

**Disconnect…** in Settings → Models moves every project on that provider back to Claude and restarts their running
sessions. Then the key is removed from `models.json` and the provider's session file is deleted.

### Moving from the old global switch

Before per-project models, Pult switched GLM on for everything in `~/.claude/settings.json`. On a computer where that
file still points at GLM and a GLM key is saved, Pult moves it over once: the file goes back to Claude, restoring the
values it had before GLM, and the projects that had no choice of their own are pinned to GLM. The first time Pult
changes `~/.claude/settings.json`, it keeps a copy as `claude-settings.bak-models.json` in its data folder.

### Warnings

When any provider besides Claude is connected, Settings → Models warns about two things that can override the
choice:

- your login shell sets `ANTHROPIC_BASE_URL`, `ANTHROPIC_API_KEY` or `ANTHROPIC_AUTH_TOKEN`;
- `~/.claude/settings.json` pins a full Claude model name, such as one starting with `claude-`.

The Bedrock group warns in every state, connected or not, when your login shell sets `CLAUDE_CODE_USE_BEDROCK` or
`AWS_BEARER_TOKEN_BEDROCK`: then every project goes through Bedrock, those on Claude too.

### Fuck Claude

Fuck Claude (`fclaude`) is an optional program that Pult can start instead of `claude`. It takes Claude Code's flags,
writes the same transcripts and live registry, and answers with its own agent, without Claude Code. It is not made
by Anthropic.

Pult installs its own copy and never uses another one:

1. It reads the description of the newest build from `https://pult.hitkey.io/fclaude.json`. Only a build served over
   HTTPS with a SHA-256 checksum is accepted.
2. It downloads the archive, checks the checksum, unpacks it with `ditto` and clears its extended attributes. The
   download server's certificate is checked by macOS (see
   [Network connections and certificates](network-connections.md)); a refused certificate is reported separately
   from a broken download.
3. It runs the program with `--version`. If it does not answer successfully within about five seconds, nothing is
   installed.
4. It renames the program into `fclaude/fclaude` in Pult's data folder and writes the version into
   `fclaude/settings.json`.

The program is replaced by a rename, not copied over, so running sessions keep the old file.

One switch, **Start sessions through Fuck Claude**, applies to every session on this computer. A session starts
through Fuck Claude only when all of these hold:

- the switch is on;
- the program is in place and can be run;
- the installed build is `2.1.332-159` or newer.

Otherwise the session starts through Claude Code, and Pult says why once the session is up. A session started
through Fuck Claude gets the same arguments it would give `claude`, and the `claude` program Pult found is passed in
the `CLAUDE_BIN` variable.

Turning the switch on or off, updating, and removing while the switch is on restart every running session of
Pult's projects right away, including one in the middle of a turn. A first install restarts nothing; it waits for you
to turn the switch on. Pult continues a turn that was cut off once the session is back. While Fuck
Claude is installed, Pult checks for a newer build 20 seconds after launch and then once a day, and tells you once per
version. Removing deletes Pult's copy and resets its settings. Fuck Claude's own settings in `~/.forgecode` stay.

## Why it is this way

- **Per project, not global.** Writing GLM into `~/.claude/settings.json` switched every session on the computer at
  once, including Claude Code outside Pult. A `--settings` value per session keeps Claude Code's own file Claude's and
  lets projects differ.
- **The choice is kept by Claude Code across restarts.** The `--settings` value is part of the session's start
  arguments, so a restarted session stays on its provider.
- **Keys are checked by a real request where the list is not enough.** MiniMax's list of models accepts both its M Plan
  keys and its standard platform keys, but only an M Plan key spends the M Plan quota. A trial request tells them
  apart. DeepSeek's balance answer shows an empty account before any session fails.
- **A local address rather than a server of ours.** The company's key stays on this computer, and nothing besides
  Pult has to run. A ready-made translation library is used instead of writing one.
- **Fuck Claude restarts without waiting.** Leaving a session on the other program until its turn ends would mix two
  programs in one project; Pult restarts at once and continues the turn instead.
- **Old Fuck Claude builds are not started.** Builds before `2.1.332-159` needed a flag that Pult no longer passes, so
  without it they would run their removed normal mode.

## Limits

- Only sessions Pult starts use the project's provider. Claude Code started outside Pult uses its own settings.
- MiniMax and DeepSeek offer one model each; GLM offers only the models in the list above.
- Bedrock offers what AWS lists for the key; a listed model may still be closed for the account. Web search does not
  work through Bedrock.
- Fuck Claude does not work with Bedrock's Claude models.
- Bedrock's other models lose their reasoning in translation, and their token count before the answer is an
  estimate (AWS has no way to count for them).
- If Pult cannot open its local address, a session on another maker's model does not start; Pult says why.
- A key check that cannot reach the provider keeps the key without proving it works.
- Fuck Claude is one setting for all sessions of the computer; you cannot choose it per project.
- Fuck Claude is experimental: some things may work differently from Claude Code or break.
