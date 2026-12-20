---
title: Settings
kind: reference
summary: Every page and item of the Settings window, in the order Pult shows them.
covers:
  - src/settings.rs
---

# Settings

This page lists the pages of the Settings window and what each item does. Open the window with ⌘, or **Pult →
Settings…**. Only one Settings window is open at a time.

Other ways in:

| From | Opens |
|------|-------|
| **Connect models…** under the session panel's **Models** row, **Models: settings…** in ⌘K | Models |
| **Fuck Claude settings…** in ⌘K | Fuck Claude |

## General

| Item | Values | What it does |
|------|--------|--------------|
| Theme | System, Light, Dark | The theme of the window. The terminal has a theme of its own, below. |
| Language | System, Русский, English | The language of the interface. System: Russian if macOS is in Russian, English otherwise. |
| Terminal theme | Dark (as iTerm2), Light (as Terminal) | The colors of the terminal canvas and text. The font and its size stay the same. |
| Terminal font size | 9 to 72, default 22 | The same as ⌘+ / ⌘− / ⌘0 in the terminal. |
| Version | — | Pult's version and the state of updates: latest version, a version available, updating, or the error of the last check. The button is **Check**, or **Update…** when a newer version is known. See [Updates](../explanation/updates.md). |
| Check automatically | on, off (default on) | Checks for updates when Pult starts and once a day. |
| Screen recording | — | Whether programs in sessions can record the screen. When it is not allowed, **Open Settings…** opens the macOS page and shows Pult in Finder, so you can drag it into the Screen Recording list. |

## Models

Which providers are connected on this computer. A project chooses its provider in the session panel. See
[Model providers and Fuck Claude](../explanation/models.md) and
[Use another model provider](../how-to/use-another-model-provider.md).

### Claude

| Item | What it does |
|------|--------------|
| Claude (Anthropic) | Always connected, through your Claude Code subscription. Every new project uses it. |

### GLM (Z.ai)

Not connected: **Connect GLM…** shows the plan and key rows, with **Cancel**.

| Item | Values | What it does |
|------|--------|--------------|
| GLM plan | International, China | Sets the server address. Changing it checks the key again. |
| API key | — | The key from your Z.ai account. Saved with Enter or **Save**, then checked; Esc puts the saved key back. |
| Main model | `glm-5.4`, `glm-5.3-flash`, `glm-5.3`, `glm-5.2`, `glm-5.1`, `glm-5`, `glm-5-turbo`, `glm-4.7`, `glm-4.5-air` | Used for Sonnet and Opus. Default `glm-5.3-flash`. |
| Light model | the same list | Used for Haiku. Default `glm-5.3-flash`. |
| Disconnect GLM… | — | After confirmation, moves the projects on GLM back to Claude and removes the key from this computer. |

### MiniMax

Not connected: **Connect MiniMax…**, with **Open Plan Details**.

| Item | What it does |
|------|--------------|
| API key | The M Plan key from your MiniMax account. Saved with Enter or **Save**, then checked. |
| Model | `MiniMax-M4`, for Sonnet, Opus and Haiku, 1M context. |
| Disconnect MiniMax… | As for GLM. |

### DeepSeek

Not connected: **Connect DeepSeek…**, with **Open DeepSeek API keys**.

| Item | What it does |
|------|--------------|
| API key | An API key from the DeepSeek Platform. Saved with Enter or **Save**, then checked against the account balance. |
| Model | `deepseek-flash`, for every role and subagent, 1M context. |
| Disconnect DeepSeek… | As for GLM. |

### Amazon Bedrock

Not connected: **Connect Bedrock…** shows the region and key rows, with **Cancel**.

| Item | Values | What it does |
|------|--------|--------------|
| Region | `eu-central-1`, `eu-west-1`, `eu-west-3`, `eu-north-1`, `eu-south-1`, `us-east-1`, `us-east-2`, `us-west-2`, `ca-central-1`, `ap-northeast-1`, `ap-southeast-2`, `ap-south-1` | The region the key was issued for. Default `eu-central-1`. Changing it checks the key again and reloads the list of models. |
| API key | — | A Bedrock API key. Saved with Enter or **Save**, then checked against AWS; the main and light models are checked with it. |
| Main model | two sections: "Claude — through Bedrock mode" (ones being retired last, marked) and "Other models — through Pult" (GLM, Kimi, Qwen, MiniMax, GPT… that AWS serves in OpenAI's format) | Used for Sonnet and Opus. Default Claude Sonnet 5. Checked when chosen. The line under it says "Through Pult · your company pays" for another maker's model. |
| Light model | the main model's section only; models the account can't use are greyed out, "closed in AWS" | Used for Haiku and subagents. Default Claude Haiku 5.5, or the main model itself when that is another maker's. Checked when chosen. |
| Disconnect Bedrock… | — | As for GLM. |

Under a model, while it is checked or after a check that found a problem:

| Text | Meaning |
|------|---------|
| Checking the model… | A request of at most 16 tokens is being sent. |
| <model> isn’t enabled on the AWS side… | AWS lists the model, but the account can't use it. The choice is kept. |
| Couldn’t check the model — AWS didn’t answer. | No answer; nothing is known about the model. |

### Key states

| Text under API key | Meaning |
|--------------------|---------|
| Checking… | The check is running. |
| Key is valid | The provider accepted the key. |
| Key saved | A key is saved and has not been checked in this window. |
| Not saved | The field differs from the saved key. |
| The key was rejected — copy it in full | The provider refused the key; it is not kept. |
| The key was rejected or has expired… | Bedrock: the key was refused, possibly for another region; it is not kept. |
| Can’t reach Z.ai / MiniMax / DeepSeek / AWS — key saved | The provider did not answer; the key is kept. |
| The key is accepted, but there is nothing to pay with… | MiniMax: not an M Plan key, or nothing to charge; the key is not kept. |
| The key works, but the DeepSeek balance is empty… | DeepSeek: the balance is empty; the key is not kept. |

### Warnings

Shown under the groups when GLM, MiniMax, DeepSeek or Bedrock is connected:

| Warning | Shown when |
|---------|------------|
| Your shell sets ANTHROPIC_BASE_URL or ANTHROPIC_API_KEY… | the login shell sets `ANTHROPIC_BASE_URL`, `ANTHROPIC_API_KEY` or `ANTHROPIC_AUTH_TOKEN` |
| Claude Code settings pin the model “…”… | `model` in `~/.claude/settings.json` is a full Claude model name |

Shown in the Bedrock group in every state:

| Warning | Shown when |
|---------|------------|
| Your shell sets CLAUDE_CODE_USE_BEDROCK or AWS_BEARER_TOKEN_BEDROCK… | the login shell sets either variable |

## Languages

One row per language: Go; Swift; Rust; TypeScript, JavaScript; Python; C, C++. See
[Set up language servers](../how-to/set-up-language-servers.md).

| Item | What it does |
|------|--------------|
| Status line | What is in place: ready, partly installed, not installed, or the step that is running. |
| Install | Installs the server, links it, turns on the Claude Code plugin and writes the rule. **Retry** after a failure. |
| Remove… | After confirmation, removes the plugin, the rule and the link, and the server unless it is part of Xcode or was not installed by Pult. |

## Folders

### Main folder

One for all of Pult: every project lives in it. New projects are created here, and **Add folders** suggests folders
from here. See [Projects and folders](../explanation/projects-and-folders.md).

| Item | What it does |
|------|--------------|
| Path and number of projects | The main folder, or **Not chosen**. |
| Choose Folder… / Choose Another… | Shown while there are no projects: picks another folder. |
| Change… | Shown once a folder is chosen: moves or renames the main folder. |

## Sync

### Server

Pult copies Claude Code transcripts to your server. See [Sync](../explanation/sync.md) and
[Connect another computer](../how-to/connect-another-computer.md).

Not connected:

| Item | What it does |
|------|--------------|
| Server address | The address of your sync server. |
| Get code | Finds the server and asks it for a connection code. |

Waiting for the code:

| Item | What it does |
|------|--------------|
| Server row | The server's name and address. |
| Connection code | The code the server sent to Telegram or wrote to its log; valid for 10 minutes. A full code is sent by itself. |
| Cancel | Goes back to the address. |
| Connect | Sends the code. |

Connected:

| Item | What it does |
|------|--------------|
| Server row, Disconnect… | After confirmation, this computer stops sending transcripts. What is on the server stays. |
| Status | Sending, all sent and when, files too large to send, or the last error. |
| Send now | Sends everything new now. |
| Carry code with the session | Commits and uncommitted changes of the session's working copy go to the server with the conversation. Files in `.gitignore` don't. |
| This computer | This computer's name on the server. |
| On the server | How much the server stores and how much space is free. |

New data goes to the server after every Claude reply, even when Pult is closed.

## Fuck Claude

An experimental stand-in for Claude Code's terminal program. See
[Model providers and Fuck Claude](../explanation/models.md).

| Item | What it does |
|------|--------------|
| Not installed / Version | The newest published version and its size, the installed version, or the download in progress with **Cancel**. |
| Install / Update / Install again / Retry | Downloads, checks and installs the newest build. A failure names its cause under the row: no network, the download broke off, the server's certificate wasn't trusted by macOS, the file didn't match, no space, or the program didn't start. |
| Start sessions through Fuck Claude | Starts Pult's sessions through Fuck Claude. Shown once it is installed; unavailable while the build is older than `2.1.332-159`. Turning it on or off restarts running sessions. |
| Remove… | After confirmation, removes Pult's copy. Sessions on it restart through Claude Code. Fuck Claude's settings (`~/.forgecode`) stay. |

## Memory

See [Memory](../explanation/memory.md).

| Item | Values | What it does |
|------|--------|--------------|
| Look after the sessions’ memory | on, off (default on) | Idle sessions and everything they started run in the background; the open project and sessions at work keep their priority. Only Pult's own sessions are touched. |
| Pause a session when memory runs out | on, off (default on) | Pauses the largest idle session; the conversation is kept. Never the open project, a session at work or an important project. |
| Memory runs out below | 5 %, 10 %, 15 %, 20 % (default 10 %) | Free memory as macOS counts it, lasting 30 seconds; or critical pressure. |
| Empty caches when the disk is nearly full | on, off (default on) | Under 15 GB free: build and package caches in your home folder (Go, Homebrew, Xcode, npm, pip, uv). |
