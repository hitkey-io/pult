---
title: Use another model provider
kind: how-to
summary: Connect GLM, MiniMax, DeepSeek or Amazon Bedrock in Settings → Models and switch a project's sessions to it.
covers:
  - src/models.rs
---

# Use another model provider

Use this when you want a project's Claude Code sessions to run on GLM (Z.ai), MiniMax, DeepSeek or Amazon
Bedrock instead of Claude.
How the choice reaches the sessions is explained in [Model providers and Fuck Claude](../explanation/models.md).

## Before you start

Get an API key from the provider:

| Provider | Where to get the key |
|----------|----------------------|
| GLM | your Z.ai account (International) or your Z.ai China account |
| MiniMax | the M Plan API key from Plan Details, `https://platform.minimax.io/console/plan` |
| DeepSeek | `https://platform.deepseek.com/api_keys`; the account needs money on its balance |
| Amazon Bedrock | a Bedrock API key from your company's AWS account, and the region it was issued for |

For MiniMax, take the M Plan key, not a standard platform key. Only the M Plan key spends the M Plan quota and Credits.

If you already set up GLM with the `@z_ai/coding-helper` utility, or MiniMax with its own setup command, Pult takes
that key at launch and the provider shows as connected.

## Steps

### Connect a provider

1. Open Settings with ⌘, and choose **Models**.
2. In the provider's group, press **Connect GLM…**, **Connect MiniMax…**, **Connect DeepSeek…** or
   **Connect Bedrock…**.
3. For GLM, choose **GLM plan**: **International** or **China**. The plan sets the server address. For Bedrock,
   choose the **Region** the key was issued for.
4. Paste the key into **API key**.
5. Press Enter or **Save**. Pult checks the key.
6. For GLM and Bedrock, choose the **Main model** (used for Sonnet and Opus) and the **Light model** (used for Haiku;
   for Bedrock, subagents too). Bedrock checks a model when you choose it. Bedrock's menu also has other makers'
   models (GLM, Kimi, Qwen, MiniMax…), which run through Pult; the light model is then one of them too.

### Switch a project

1. Open the project.
2. Show the side panel with ⌥⌘B if it is hidden.
3. In the **Session** card, open the **Models** menu and choose the provider. With Bedrock connected, choose one of
   its models instead, such as **Kimi K3.1 (Bedrock)**; type in the menu to find it.
4. If Claude is in the middle of a turn, confirm with **Switch**. The turn stops; the conversation is kept.

You can also press ⌘K and run **This project: switch to GLM**, **This project: switch to MiniMax**, **This project:
switch to DeepSeek**, **This project: switch to Bedrock** or **This project: switch to Claude**. **Models: settings…** in the same list opens Settings →
Models.

The effort level stays yours on every provider: set it with `/effort` in the session, Pult does not change it.

## Check the result

- In Settings → Models, the key row says **Key is valid**.
- After switching, a notification says "“<project>” now uses <provider>. The conversation goes on." A paused project
  says "“<project>” will use <provider> from its next start." instead.
- The **Models** row shows the new provider.

## If it does not work

| What you see | What to do |
|--------------|------------|
| The key was rejected — copy it in full | Paste the whole key again. For GLM, check that the plan matches the account. |
| The key is accepted, but there is nothing to pay with… (MiniMax) | Take the M Plan key from Plan Details; a standard platform key is charged to the platform balance. |
| The key works, but the DeepSeek balance is empty… | Top up the DeepSeek balance and save the key again. |
| Can’t reach Z.ai, MiniMax or DeepSeek — key saved | The provider did not answer. The key is kept; check your connection and save it again later. |
| The key was rejected or has expired… (Bedrock) | Check that the region is the one the key was issued for, or ask whoever issued it for a new key. |
| <model> isn’t enabled on the AWS side… (Bedrock) | AWS lists the model, but the account has no subscription for it. Choose another model, or ask your company's AWS administrator to enable it. |
| Can’t reach AWS — key saved | AWS did not answer. The key is kept; save it again later. |
| The context shows as nearly full and is compacted at the first answer after switching to Claude | Expected when the conversation used more than half the window on GLM, MiniMax or DeepSeek: Claude counts about twice as many tokens for the same text. See [Models](../explanation/models.md). |
| Enter a <provider> key to switch to it. | The provider has no key yet. Connect it first. |
| Warning about `ANTHROPIC_BASE_URL` or `ANTHROPIC_API_KEY` | Your shell sets them and can override the choice. Remove them from `~/.zshrc`. |
| Warning that Claude Code settings pin a model | Change `model` in `~/.claude/settings.json` to `sonnet`, `opus` or `haiku`. |
| Warning about `CLAUDE_CODE_USE_BEDROCK` or `AWS_BEARER_TOKEN_BEDROCK` | Your shell sends every project to Bedrock. Remove them from `~/.zshrc` and connect Bedrock in Settings instead. |
| The provider cannot be chosen in the **Models** menu | It has no key. Press **Connect models…** under the menu. |

## Disconnect a provider

1. Open Settings → **Models**.
2. Press **Disconnect GLM…**, **Disconnect MiniMax…**, **Disconnect DeepSeek…** or **Disconnect Bedrock…**.
3. Confirm with **Disconnect**.

Projects on that provider go back to Claude, and their running sessions restart. The key is removed from this
computer.
