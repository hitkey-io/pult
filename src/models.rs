//! Which models Claude Code talks to: Claude, GLM (Z.ai) or MiniMax.
//!
//! GLM serves the Anthropic protocol on its own address, so Claude Code only needs to be told where to go:
//! the `env` block of `~/.claude/settings.json` (read once when a Claude Code process starts). The
//! `@z_ai/coding-helper` utility does exactly that. Pult does the same, with two differences: the values the
//! user had before are remembered and put back when switching to Claude (the utility just deletes the keys),
//! and the running sessions are restarted right away (`sessions::restart`) so the switch takes effect now.
//!
//! The GLM settings (plan, key, models) live in `models.json` in Pult's data folder (mode 600). The key is
//! never printed or logged.
//!
//! Since 0.2.0 the models are chosen per project. `~/.claude/settings.json` stays Claude's; a GLM project's session
//! is started with `--settings <glm-session.json>` (`session_flag`), a file in Pult's data folder (mode 600) that
//! carries GLM's variables and the shared-checkout setting. Claude Code keeps the flag in the job's `respawnFlags`,
//! so the session stays on GLM across restarts; switching a project rewrites that flag and restarts its session.
//! A Mac where the old global switch left GLM in `settings.json` is moved over once (`migrate_global`).
//!
//! MiniMax works the same way (0.8.0): its key is in `models.json` → `minimax`, its sessions start with
//! `minimax-session.json`. The values are the ones MiniMax gives for Claude Code on its M Plan (one address, one model),
//! so there is neither a plan nor a model to choose.
//!
//! Amazon Bedrock (0.11.0) is Claude through a company's AWS account: a Bedrock API key and a region. Its session file
//! turns on Claude Code's own Bedrock mode (`CLAUDE_CODE_USE_BEDROCK`, `AWS_REGION`, `AWS_BEARER_TOKEN_BEDROCK`) and names
//! the main and the light model. The models offered are the ones AWS lists for the key in that region (`bedrock_models`),
//! each by the inference profile it is called through.
//!
//! Bedrock also serves models of other makers (GLM, Kimi, Qwen, MiniMax, GPT…) that answer only in OpenAI's format
//! (0.12.0). Claude Code can't speak to them through its Bedrock mode, so a session on one of them talks to Pult's own
//! local address (`bedrock_route`), which translates between the two formats — the way GLM and DeepSeek serve
//! Claude Code on their own addresses.

use std::{
    collections::BTreeMap,
    fs,
    io::Write as _,
    os::unix::fs::OpenOptionsExt as _,
    path::{Path, PathBuf},
    time::Duration,
};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::sync::Paths;

/// The models GLM serves for Claude Code, newest first. The first one the utility offers by default is
/// `DEFAULT_MODEL`.
pub const MODELS: [&str; 9] = ["glm-5.4", "glm-5.3-flash", "glm-5.3", "glm-5.2", "glm-5.1", "glm-5", "glm-5-turbo", "glm-4.7", "glm-4.5-air"];
pub const DEFAULT_MODEL: &str = "glm-5.3-flash";

/// Variables the switch owns. Their previous values are saved before GLM sets them and returned afterwards.
const MANAGED: [&str; 12] = [
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_AUTH_TOKEN",
    "ANTHROPIC_BASE_URL",
    "API_TIMEOUT_MS",
    "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC",
    "ANTHROPIC_DEFAULT_HAIKU_MODEL",
    "ANTHROPIC_DEFAULT_SONNET_MODEL",
    "ANTHROPIC_DEFAULT_OPUS_MODEL",
    "DISABLE_TELEMETRY",
    "CLAUDE_CODE_SIMPLE_SYSTEM_PROMPT",
    "CLAUDE_CODE_AUTO_COMPACT_WINDOW",
    "CLAUDE_CODE_MAX_CONTEXT_TOKENS",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Provider {
    Claude,
    Glm,
    Minimax,
    Deepseek,
    Bedrock,
}

/// Where DeepSeek serves the Anthropic protocol.
pub const DEEPSEEK_URL: &str = "https://api.deepseek.com/anthropic";
/// The model DeepSeek gives Claude Code (owner's choice: Flash). Claude Code needs `[1m]` for its 1M context window.
pub const DEEPSEEK_MODEL: &str = "deepseek-flash";
/// Where the DeepSeek key is taken.
pub const DEEPSEEK_KEYS_URL: &str = "https://platform.deepseek.com/api_keys";
/// Where the key is checked: the account's balance, asked with the key — a wrong key gets 401, an empty account
/// answers `is_available: false`. Costs nothing.
const DEEPSEEK_BALANCE_URL: &str = "https://api.deepseek.com/user/balance";

/// Where MiniMax serves the Anthropic protocol (M Plan).
pub const MINIMAX_URL: &str = "https://api.minimax.io/anthropic";
/// The model MiniMax gives Claude Code on its M Plan. Claude Code needs `[1m]` for its 1M context window.
pub const MINIMAX_MODEL: &str = "MiniMax-M4";
/// The console page with the M Plan API key. The platform's own API keys are a different kind: they don't spend the
/// M Plan quota and Credits.
pub const MINIMAX_PLAN_URL: &str = "https://platform.minimax.io/console/plan";
/// Where the MiniMax key is checked: the list of models, asked with the key.
const MINIMAX_MODELS_URL: &str = "https://api.minimax.io/anthropic/v1/models";
/// Where a key the list accepts is tried with a request of its own.
const MINIMAX_TRIAL_URL: &str = "https://api.minimax.io/anthropic/v1/messages";
/// How much the trial request may write.
const MINIMAX_TRIAL_TOKENS: u32 = 16;

/// MiniMax in `models.json`.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Minimax {
    #[serde(default)]
    pub key: String,
}

/// The region Bedrock starts in: the one the company's key was given for.
pub const BEDROCK_REGION: &str = "eu-central-1";
/// The regions offered, in the order of the menu.
pub const BEDROCK_REGIONS: [&str; 12] = [
    "eu-central-1",
    "eu-west-1",
    "eu-west-3",
    "eu-north-1",
    "eu-south-1",
    "us-east-1",
    "us-east-2",
    "us-west-2",
    "ca-central-1",
    "ap-northeast-1",
    "ap-southeast-2",
    "ap-south-1",
];
/// What a request of a check may write.
const BEDROCK_TRIAL_TOKENS: u32 = 16;

/// A Claude model Bedrock offers: what the session is told (`id`, an inference profile where there is one), what the
/// menu shows, and whether AWS is retiring it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BedrockModel {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub legacy: bool,
    /// Not Claude: answers only in OpenAI's format, so its sessions go through Pult's local address.
    #[serde(default)]
    pub other: bool,
    /// The last check found the account can't use it (no Marketplace subscription, not available for the account).
    #[serde(default)]
    pub closed: bool,
}

/// Bedrock in `models.json`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Bedrock {
    #[serde(default)]
    pub key: String,
    #[serde(default = "default_region")]
    pub region: String,
    /// Gets Sonnet and Opus. Empty — the default (Sonnet 5): the key is a company's, Opus costs several times more.
    #[serde(default)]
    pub main: String,
    /// Gets Haiku and subagents. Empty — Haiku 5.5.
    #[serde(default)]
    pub small: String,
    /// The models AWS listed for the key in `region` at the last check.
    #[serde(default)]
    pub models: Vec<BedrockModel>,
    /// When every model was last tried with the key (seconds since 1970); 0 — never.
    #[serde(default)]
    pub checked_at: u64,
}

fn default_region() -> String {
    BEDROCK_REGION.into()
}

impl Default for Bedrock {
    fn default() -> Self {
        Self { key: String::new(), region: default_region(), main: String::new(), small: String::new(), models: Vec::new(), checked_at: 0 }
    }
}

impl Bedrock {
    /// The models to choose from: the ones AWS listed, else the ones known to be there.
    pub fn choices(&self) -> Vec<BedrockModel> {
        if self.models.is_empty() { known_bedrock_models(&self.region) } else { self.models.clone() }
    }

    fn pick(&self, chosen: &str, wanted: &str) -> String {
        let choices = self.choices();
        if !chosen.is_empty() && choices.iter().any(|model| model.id == chosen) {
            return chosen.to_string();
        }
        // Another maker's model the list doesn't hold right now (not answered yet) stays: dropping it would move the
        // project to another model behind the owner's back.
        if !chosen.is_empty() && !is_claude_id(chosen) {
            return chosen.to_string();
        }
        // The model wanted, if the account can use it; else the first Claude model it can use (the company's key may
        // open only a few); else the one wanted anyway.
        let named = |model: &&BedrockModel| model.name.eq_ignore_ascii_case(wanted);
        choices
            .iter()
            .find(|model| named(model) && !model.closed)
            .or_else(|| choices.iter().find(|model| !model.closed && !model.other && !model.legacy))
            .or_else(|| choices.iter().find(|model| !model.closed && !model.other))
            .or_else(|| choices.iter().find(named))
            .or_else(|| choices.iter().find(|model| !model.legacy && !model.other))
            .map(|model| model.id.clone())
            .unwrap_or_else(|| if chosen.is_empty() { format!("{}anthropic.claude-sonnet-5", geo_prefix(&self.region)) } else { chosen.to_string() })
    }

    /// The main model in effect.
    pub fn main_model(&self) -> String {
        self.pick(&self.main, "Claude Sonnet 5")
    }

    /// The light model in effect. One session goes either through Claude Code's Bedrock mode or through Pult's
    /// address, so the light model is of the main model's kind: of another kind, it is the main model itself.
    pub fn small_model(&self) -> String {
        let main = self.main_model();
        if !is_claude_id(&main) {
            let small = if self.small.is_empty() { String::new() } else { self.pick(&self.small, "") };
            return if !small.is_empty() && !is_claude_id(&small) { small } else { main };
        }
        let small = self.pick(&self.small, "Claude Haiku 5.5");
        if is_claude_id(&small) { small } else { self.pick("", "Claude Haiku 5.5") }
    }

    /// The main model is not Claude: sessions go through Pult's local address.
    pub fn through_pult(&self) -> bool {
        !is_claude_id(&self.main_model())
    }
}

/// A Bedrock id of a Claude model (`eu.anthropic.claude-…`, `anthropic.claude-…`).
pub fn is_claude_id(id: &str) -> bool {
    id.to_ascii_lowercase().contains("anthropic.claude")
}

/// A project on Bedrock whose sessions go through Pult's local address (its main model is not Claude).
pub fn bedrock_through_pult(paths: &Paths) -> bool {
    load(paths).bedrock.through_pult()
}

/// The prefix of the region's own inference profiles: `eu.` for Europe, `us.` for the Americas, `apac.` for Asia.
fn geo_prefix(region: &str) -> &'static str {
    if region.starts_with("eu-") {
        "eu."
    } else if region.starts_with("us-") || region.starts_with("ca-") {
        "us."
    } else {
        "apac."
    }
}

/// The Claude models Bedrock had on 20.12.2026 (the list AWS gave for the company's key in eu-central-1): used until
/// AWS answers for the key itself. Fable is called through the global profile only.
fn known_bedrock_models(region: &str) -> Vec<BedrockModel> {
    let geo = geo_prefix(region);
    let model = |id: &str, name: &str, global: bool, legacy: bool| BedrockModel {
        id: format!("{}anthropic.{id}", if global { "global." } else { geo }),
        name: name.into(),
        legacy,
        other: false,
        closed: false,
    };
    vec![
        model("claude-opus-5-5", "Claude Opus 5.5", false, false),
        model("claude-opus-5", "Claude Opus 5", false, false),
        model("claude-opus-4-8", "Claude Opus 4.8", false, false),
        model("claude-opus-4-7", "Claude Opus 4.7", false, false),
        model("claude-opus-4-6-v1", "Claude Opus 4.6", false, false),
        model("claude-sonnet-5-5", "Claude Sonnet 5.5", false, false),
        model("claude-sonnet-5", "Claude Sonnet 5", false, false),
        model("claude-sonnet-4-6", "Claude Sonnet 4.6", false, false),
        model("claude-haiku-5-5", "Claude Haiku 5.5", false, false),
        model("claude-haiku-4-5-20251001-v1:0", "Claude Haiku 4.5", false, false),
        model("claude-fable-5-2", "Claude Fable 5.2", true, false),
        model("claude-fable-5-1", "Claude Fable 5.1", true, false),
        model("claude-fable-5", "Claude Fable 5", true, false),
        model("claude-opus-4-5-20251101-v1:0", "Claude Opus 4.5", false, true),
        model("claude-sonnet-4-5-20250929-v1:0", "Claude Sonnet 4.5", false, true),
    ]
}

/// DeepSeek in `models.json`.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Deepseek {
    #[serde(default)]
    pub key: String,
}

/// Which Z.ai service the key belongs to: they are separate accounts on separate addresses.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Plan {
    #[default]
    Global,
    China,
}

impl Plan {
    /// Where Claude Code is sent.
    pub fn base_url(self) -> &'static str {
        match self {
            Plan::Global => "https://api.z.ai/api/anthropic",
            Plan::China => "https://open.bigmodel.cn/api/anthropic",
        }
    }

    /// Where the key is checked: the list of models the key can use.
    fn models_url(self) -> &'static str {
        match self {
            Plan::Global => "https://api.z.ai/api/coding/paas/v4/models",
            Plan::China => "https://open.bigmodel.cn/api/coding/paas/v4/models",
        }
    }

}

fn default_model() -> String {
    DEFAULT_MODEL.into()
}

/// `models.json`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Config {
    #[serde(default)]
    pub plan: Plan,
    #[serde(default)]
    pub key: String,
    /// Gets Sonnet and Opus.
    #[serde(default = "default_model")]
    pub main: String,
    /// Gets Haiku.
    #[serde(default = "default_model")]
    pub small: String,
    /// What the managed variables held before GLM took them: `null` — the variable wasn't there.
    #[serde(default)]
    pub saved: Option<BTreeMap<String, Option<Value>>>,
    /// Pult 0.2–0.3.0: projects with no choice of their own used GLM. Since 0.3.1 every project without a choice is on
    /// Claude; `take_default_glm` pins those projects to GLM once and clears this.
    #[serde(default)]
    pub default_glm: bool,
    /// GLM was disconnected in Settings: the `@z_ai/coding-helper` key is not taken again by itself.
    #[serde(default)]
    pub disconnected: bool,
    #[serde(default)]
    pub minimax: Minimax,
    #[serde(default)]
    pub deepseek: Deepseek,
    #[serde(default)]
    pub bedrock: Bedrock,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            plan: Plan::Global,
            key: String::new(),
            main: default_model(),
            small: default_model(),
            saved: None,
            default_glm: false,
            disconnected: false,
            minimax: Minimax::default(),
            deepseek: Deepseek::default(),
            bedrock: Bedrock::default(),
        }
    }
}

impl Config {
    pub fn has_key(&self) -> bool {
        !self.key.trim().is_empty()
    }

    /// The provider can be used: Claude always, the others once a key is saved.
    pub fn connected(&self, provider: Provider) -> bool {
        match provider {
            Provider::Claude => true,
            Provider::Glm => self.has_key(),
            Provider::Minimax => !self.minimax.key.trim().is_empty(),
            Provider::Deepseek => !self.deepseek.key.trim().is_empty(),
            Provider::Bedrock => !self.bedrock.key.trim().is_empty(),
        }
    }
}

fn config_path(paths: &Paths) -> PathBuf {
    paths.app.join("models.json")
}

fn settings_path(paths: &Paths) -> PathBuf {
    paths.claude.join("settings.json")
}

pub fn load(paths: &Paths) -> Config {
    fs::read_to_string(config_path(paths)).ok().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default()
}

/// Write a file so that nobody ever reads half of it; a new file gets `mode`.
fn write_atomic(path: &Path, text: &str, mode: u32) -> Result<(), String> {
    let temp = path.with_extension(format!("{}.tmp", std::process::id()));
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true).mode(mode);
    let result = options.open(&temp).and_then(|mut file| file.write_all(text.as_bytes())).and_then(|()| fs::rename(&temp, path));
    result.map_err(|error| {
        let _ = fs::remove_file(&temp);
        error.to_string()
    })
}

/// The key and plan the `@z_ai/coding-helper` utility saved (`~/.chelper/config.yaml`, `api_key:` and `plan:`).
fn helper_settings(paths: &Paths) -> Option<(Plan, String)> {
    let text = fs::read_to_string(paths.home.join(".chelper").join("config.yaml")).ok()?;
    let value = |name: &str| {
        text.lines().find_map(|line| {
            let rest = line.trim().strip_prefix(name)?.strip_prefix(':')?;
            let rest = rest.trim().trim_matches(|c| c == '"' || c == '\'');
            (!rest.is_empty()).then(|| rest.to_string())
        })
    };
    let plan = if value("plan").is_some_and(|plan| plan.contains("china") || plan.contains("cn")) { Plan::China } else { Plan::Global };
    Some((plan, value("api_key")?))
}

/// If Pult has no GLM key yet but the utility saved one, take it (and its plan): the user already gave it to
/// the same service on this Mac. The utility's file stays as it is. `true` — something was taken.
pub fn adopt_helper_key(paths: &Paths) -> bool {
    let mut config = load(paths);
    if config.has_key() || config.disconnected {
        return false;
    }
    let Some((plan, key)) = helper_settings(paths) else {
        return false;
    };
    config.plan = plan;
    config.key = key;
    save(paths, &config).is_ok()
}

/// If Pult has no MiniMax key yet but MiniMax's own setup (`mmx-cli agent setup`) pointed Claude Code at MiniMax in
/// `~/.claude/settings.json`, take that key: the user already gave it to the same service on this Mac. The file stays
/// as it is. `true` — the key was taken.
pub fn adopt_minimax_key(paths: &Paths) -> bool {
    let mut config = load(paths);
    if config.connected(Provider::Minimax) {
        return false;
    }
    let Ok(settings) = read_settings(paths) else {
        return false;
    };
    let Some(env) = env_of(&settings) else {
        return false;
    };
    let text = |name: &str| env.get(name).and_then(Value::as_str).map(str::trim).filter(|value| !value.is_empty());
    if !text("ANTHROPIC_BASE_URL").is_some_and(|url| url.contains("minimax")) {
        return false;
    }
    let Some(key) = text("ANTHROPIC_AUTH_TOKEN").or_else(|| text("ANTHROPIC_API_KEY")) else {
        return false;
    };
    config.minimax.key = key.to_string();
    save(paths, &config).is_ok()
}

pub fn save(paths: &Paths, config: &Config) -> Result<(), String> {
    fs::create_dir_all(&paths.app).map_err(|error| error.to_string())?;
    let text = serde_json::to_string_pretty(config).map_err(|error| error.to_string())?;
    write_atomic(&config_path(paths), &text, 0o600)
}

fn read_settings(paths: &Paths) -> Result<Value, String> {
    match fs::read_to_string(settings_path(paths)) {
        Ok(text) if text.trim().is_empty() => Ok(json!({})),
        Ok(text) => serde_json::from_str(&text).map_err(|_| "Claude Code settings aren't valid JSON".to_string()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(json!({})),
        Err(error) => Err(error.to_string()),
    }
}

fn write_settings(paths: &Paths, settings: &Value) -> Result<(), String> {
    let path = settings_path(paths);
    // Once, before the first change: the file is the user's.
    let backup = paths.app.join("claude-settings.bak-models.json");
    if path.exists() && !backup.exists() {
        let _ = fs::create_dir_all(&paths.app);
        let _ = fs::copy(&path, &backup);
    }
    let text = serde_json::to_string_pretty(settings).map_err(|error| error.to_string())?;
    // The file keeps the permissions it had; a new one is private — it holds the key while GLM is on, as with the utility.
    let mode = fs::metadata(&path).map(|meta| std::os::unix::fs::PermissionsExt::mode(&meta.permissions()) & 0o777).unwrap_or(0o600);
    write_atomic(&path, &(text + "\n"), mode)
}

fn env_of(settings: &Value) -> Option<&Map<String, Value>> {
    settings.get("env").and_then(Value::as_object)
}

/// Who Claude Code talks to now — read from the file, not from what Pult remembers: the utility, another
/// computer's copy of the file or the user's own editing can change it.
pub fn current(paths: &Paths) -> Provider {
    let settings = read_settings(paths).unwrap_or_else(|_| json!({}));
    let url = env_of(&settings).and_then(|env| env.get("ANTHROPIC_BASE_URL")).and_then(Value::as_str).unwrap_or("");
    if url.contains("api.z.ai") || url.contains("bigmodel.cn") { Provider::Glm } else { Provider::Claude }
}

/// The model with the `[1m]` suffix Claude Code needs for a 1M context window (all known GLM models have it).
fn with_window(model: &str) -> String {
    let known = MODELS.contains(&model.trim_end_matches("[1m]"));
    if known && !model.to_lowercase().ends_with("[1m]") { format!("{model}[1m]") } else { model.to_string() }
}

fn glm_env(config: &Config) -> Vec<(&'static str, String)> {
    vec![
        ("ANTHROPIC_AUTH_TOKEN", config.key.trim().to_string()),
        ("ANTHROPIC_BASE_URL", config.plan.base_url().to_string()),
        ("API_TIMEOUT_MS", "3000000".into()),
        ("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1".into()),
        ("ANTHROPIC_DEFAULT_HAIKU_MODEL", with_window(&config.small)),
        ("ANTHROPIC_DEFAULT_SONNET_MODEL", with_window(&config.main)),
        ("ANTHROPIC_DEFAULT_OPUS_MODEL", with_window(&config.main)),
        ("DISABLE_TELEMETRY", "1".into()),
        ("CLAUDE_CODE_SIMPLE_SYSTEM_PROMPT", "0".into()),
        ("CLAUDE_CODE_AUTO_COMPACT_WINDOW", "1000000".into()),
        ("CLAUDE_CODE_MAX_CONTEXT_TOKENS", "1000000".into()),
    ]
}

/// What MiniMax gives Claude Code on its M Plan page, plus what GLM gets too: a long timeout and no traffic or
/// telemetry meant for Anthropic. Not the page's `CLAUDE_CODE_EFFORT_LEVEL=max`: a variable beats `/effort` and the
/// effort in settings, so the effort a person chose was put back to max. Compaction waits for the whole 1M window, as Claude's does: MiniMax's page says
/// 512K, but Claude Code measures the window against it, so a conversation at half of Claude's window showed full
/// and was compacted the moment the project moved to MiniMax (the model takes past 600K).
fn minimax_env(config: &Config) -> Vec<(&'static str, String)> {
    let model = format!("{MINIMAX_MODEL}[1m]");
    vec![
        ("ANTHROPIC_AUTH_TOKEN", config.minimax.key.trim().to_string()),
        ("ANTHROPIC_BASE_URL", MINIMAX_URL.to_string()),
        ("API_TIMEOUT_MS", "3000000".into()),
        ("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1".into()),
        ("DISABLE_TELEMETRY", "1".into()),
        ("ANTHROPIC_MODEL", model.clone()),
        ("ANTHROPIC_DEFAULT_HAIKU_MODEL", model.clone()),
        ("ANTHROPIC_DEFAULT_SONNET_MODEL", model.clone()),
        ("ANTHROPIC_DEFAULT_OPUS_MODEL", model),
        ("CLAUDE_CODE_AUTO_COMPACT_WINDOW", "1000000".into()),
    ]
}

/// What DeepSeek gives Claude Code on its integration page (Flash for every role, subagents included), plus what GLM
/// and MiniMax get too: a long timeout and no traffic or telemetry meant for Anthropic. Not the page's effort level
/// (see `minimax_env`). Compaction waits for the whole
/// 1M window, as Claude's does, not at the page's 786 432 tokens (the model takes past 900K).
fn deepseek_env(config: &Config) -> Vec<(&'static str, String)> {
    let long = format!("{DEEPSEEK_MODEL}[1m]");
    vec![
        ("ANTHROPIC_AUTH_TOKEN", config.deepseek.key.trim().to_string()),
        ("ANTHROPIC_BASE_URL", DEEPSEEK_URL.to_string()),
        ("API_TIMEOUT_MS", "3000000".into()),
        ("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1".into()),
        ("DISABLE_TELEMETRY", "1".into()),
        ("ANTHROPIC_MODEL", long.clone()),
        ("ANTHROPIC_DEFAULT_OPUS_MODEL", long.clone()),
        ("ANTHROPIC_DEFAULT_SONNET_MODEL", long),
        ("ANTHROPIC_DEFAULT_HAIKU_MODEL", DEEPSEEK_MODEL.to_string()),
        ("CLAUDE_CODE_SUBAGENT_MODEL", DEEPSEEK_MODEL.to_string()),
        ("CLAUDE_CODE_AUTO_COMPACT_WINDOW", "1000000".into()),
    ]
}

/// Claude Code's own Bedrock mode with the company's key and region, and the two models chosen. Claude Code turns off
/// its traffic meant for Anthropic by itself in this mode.
fn bedrock_env(config: &Config) -> Result<Vec<(&'static str, String)>, String> {
    let bedrock = &config.bedrock;
    let (main, small) = (bedrock.main_model(), bedrock.small_model());
    if bedrock.through_pult() {
        // Another maker's model: Pult's local address in place of a provider's, as with GLM — and Claude Code's own
        // Bedrock mode off, even if the shell turns it on.
        let route = crate::bedrock_route::ensure().map_err(|error| format!("route: {error}"))?;
        return Ok(vec![
            ("ANTHROPIC_BASE_URL", route.base_url()),
            ("ANTHROPIC_AUTH_TOKEN", route.token.clone()),
            ("CLAUDE_CODE_USE_BEDROCK", "0".into()),
            ("API_TIMEOUT_MS", "3000000".into()),
            ("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1".into()),
            ("DISABLE_TELEMETRY", "1".into()),
            ("ANTHROPIC_MODEL", main.clone()),
            ("ANTHROPIC_DEFAULT_OPUS_MODEL", main.clone()),
            ("ANTHROPIC_DEFAULT_SONNET_MODEL", main),
            ("ANTHROPIC_DEFAULT_HAIKU_MODEL", small.clone()),
            ("CLAUDE_CODE_SUBAGENT_MODEL", small),
        ]);
    }
    Ok(vec![
        ("CLAUDE_CODE_USE_BEDROCK", "1".into()),
        ("AWS_REGION", bedrock.region.trim().to_string()),
        ("AWS_BEARER_TOKEN_BEDROCK", bedrock.key.trim().to_string()),
        ("ANTHROPIC_MODEL", main.clone()),
        ("ANTHROPIC_DEFAULT_OPUS_MODEL", main.clone()),
        ("ANTHROPIC_DEFAULT_SONNET_MODEL", main),
        ("ANTHROPIC_DEFAULT_HAIKU_MODEL", small.clone()),
        ("CLAUDE_CODE_SUBAGENT_MODEL", small),
    ])
}

/// Point Claude Code at `to`. The settings of GLM (`models.json`) are read here; a missing key is an error.
pub fn apply(paths: &Paths, to: Provider) -> Result<(), String> {
    let mut config = load(paths);
    let mut settings = read_settings(paths)?;
    if !settings.is_object() {
        settings = json!({});
    }
    let was = current(paths);
    let root = settings.as_object_mut().expect("checked above");
    let env = root.entry("env").or_insert_with(|| json!({}));
    if !env.is_object() {
        *env = json!({});
    }
    let env = env.as_object_mut().expect("checked above");
    match to {
        Provider::Glm => {
            if !config.has_key() {
                return Err("no GLM key".into());
            }
            // Remember what was there — unless GLM is already on: then those are GLM's own values (or the
            // utility's, and there is nothing of the user's to return).
            if was == Provider::Claude {
                config.saved = Some(MANAGED.iter().map(|name| ((*name).to_string(), env.get(*name).cloned())).collect());
                save(paths, &config)?;
            }
            env.remove("ANTHROPIC_API_KEY");
            for (name, value) in glm_env(&config) {
                env.insert(name.into(), Value::String(value));
            }
            write_settings(paths, &settings)
        }
        Provider::Minimax | Provider::Deepseek | Provider::Bedrock => Err("the global switch is GLM's only".into()),
        Provider::Claude => {
            for name in MANAGED {
                match config.saved.as_ref().and_then(|saved| saved.get(name)) {
                    Some(Some(value)) => {
                        env.insert(name.into(), value.clone());
                    }
                    _ => {
                        env.remove(name);
                    }
                }
            }
            if env.is_empty() {
                root.remove("env");
            }
            write_settings(paths, &settings)?;
            // Only now: if the file didn't go through, the saved values are still needed.
            config.saved = None;
            save(paths, &config)
        }
    }
}

/// `claude` / `glm` as stored with a project.
/// The old "projects without a choice use GLM" (Pult 0.2–0.3.0): `true` once, then it is cleared — the caller pins
/// those projects to GLM, so nothing moves.
pub fn take_default_glm(paths: &Paths) -> bool {
    let mut config = load(paths);
    if !config.default_glm {
        return false;
    }
    config.default_glm = false;
    save(paths, &config).is_ok()
}

/// Disconnect a provider on this computer: its key is forgotten (for GLM the helper's key is not taken again; plan and
/// models stay) and its session file goes.
pub fn disconnect(paths: &Paths, provider: Provider) -> Result<(), String> {
    let mut config = load(paths);
    match provider {
        Provider::Claude => return Ok(()),
        Provider::Glm => {
            config.key.clear();
            config.disconnected = true;
            config.default_glm = false;
        }
        Provider::Minimax => config.minimax.key.clear(),
        Provider::Deepseek => config.deepseek.key.clear(),
        Provider::Bedrock => {
            config.bedrock.key.clear();
            config.bedrock.models.clear();
        }
    }
    save(paths, &config)?;
    if let Some(file) = session_file(provider) {
        let _ = fs::remove_file(paths.app.join(file));
    }
    Ok(())
}

/// The provider whose model this is: `glm-…` — GLM, `MiniMax-…` — MiniMax, `deepseek-…` — DeepSeek, a Bedrock id
/// (`eu.anthropic.claude-…`, `anthropic.claude-…`, an `arn:aws:bedrock:` one) — Bedrock, anything else — Claude.
pub fn provider_of_model(model: &str) -> Provider {
    let model = model.to_ascii_lowercase();
    // Bedrock's ids start with the maker or the region group and a dot: `zai.glm-4.7-flash`, `minimax.minimax-m2.5`,
    // `eu.anthropic.claude-…`; GLM's own names have a hyphen before the first dot (`glm-5.4`).
    let maker = model.split_once('.').is_some_and(|(head, _)| !head.is_empty() && head.chars().all(|c| c.is_ascii_lowercase()));
    if maker || model.contains("anthropic.claude") || model.starts_with("arn:aws:bedrock") {
        Provider::Bedrock
    } else if model.starts_with("glm") {
        Provider::Glm
    } else if model.starts_with("minimax") {
        Provider::Minimax
    } else if model.starts_with("deepseek") {
        Provider::Deepseek
    } else {
        Provider::Claude
    }
}

pub fn provider_name(provider: Provider) -> &'static str {
    match provider {
        Provider::Claude => crate::i18n::t("models.claude"),
        Provider::Glm => crate::i18n::t("models.glm"),
        Provider::Minimax => crate::i18n::t("models.minimax"),
        Provider::Deepseek => crate::i18n::t("models.deepseek"),
        Provider::Bedrock => crate::i18n::t("models.bedrock"),
    }
}

pub fn provider_key(provider: Provider) -> &'static str {
    match provider {
        Provider::Claude => "claude",
        Provider::Glm => "glm",
        Provider::Minimax => "minimax",
        Provider::Deepseek => "deepseek",
        Provider::Bedrock => "bedrock",
    }
}

pub fn provider_from_key(key: &str) -> Option<Provider> {
    match key {
        "claude" => Some(Provider::Claude),
        "glm" => Some(Provider::Glm),
        "minimax" => Some(Provider::Minimax),
        "deepseek" => Some(Provider::Deepseek),
        "bedrock" => Some(Provider::Bedrock),
        _ => None,
    }
}

/// The settings file GLM sessions are started with.
const GLM_SESSION: &str = "glm-session.json";
/// The settings file MiniMax sessions are started with.
const MINIMAX_SESSION: &str = "minimax-session.json";
/// The settings file DeepSeek sessions are started with.
const DEEPSEEK_SESSION: &str = "deepseek-session.json";
/// The settings file Bedrock sessions are started with.
const BEDROCK_SESSION: &str = "bedrock-session.json";

fn session_file(provider: Provider) -> Option<&'static str> {
    match provider {
        Provider::Claude => None,
        Provider::Glm => Some(GLM_SESSION),
        Provider::Minimax => Some(MINIMAX_SESSION),
        Provider::Deepseek => Some(DEEPSEEK_SESSION),
        Provider::Bedrock => Some(BEDROCK_SESSION),
    }
}

/// Write the session settings of `provider`: the shared-checkout setting every Pult session has, plus the
/// provider's variables. Returns its path. A missing key is an error.
pub fn write_session(paths: &Paths, provider: Provider) -> Result<PathBuf, String> {
    let config = load(paths);
    let Some(file) = session_file(provider) else {
        return Err("Claude has no session file".into());
    };
    if !config.connected(provider) {
        return Err("no key".into());
    }
    let vars = match provider {
        Provider::Glm => glm_env(&config),
        Provider::Deepseek => deepseek_env(&config),
        Provider::Bedrock => bedrock_env(&config)?,
        _ => minimax_env(&config),
    };
    let mut settings: Value = serde_json::from_str(crate::sessions::SHARED_CHECKOUT[1]).unwrap_or_else(|_| json!({}));
    let env: Map<String, Value> = vars.into_iter().map(|(name, value)| (name.to_string(), Value::String(value))).collect();
    settings["env"] = Value::Object(env);
    fs::create_dir_all(&paths.app).map_err(|error| error.to_string())?;
    let path = paths.app.join(file);
    let text = serde_json::to_string_pretty(&settings).map_err(|error| error.to_string())?;
    write_atomic(&path, &(text + "\n"), 0o600)?;
    Ok(path)
}

/// The `--settings` value a session of a project on `provider` is started with.
pub fn session_flag(paths: &Paths, provider: Provider) -> Result<String, String> {
    match provider {
        Provider::Claude => Ok(crate::sessions::SHARED_CHECKOUT[1].to_string()),
        Provider::Glm | Provider::Minimax | Provider::Deepseek | Provider::Bedrock => {
            write_session(paths, provider).map(|path| path.to_string_lossy().into_owned())
        }
    }
}

/// Keep the session files in step with the saved keys and models (sessions read them when they start).
pub fn refresh_sessions(paths: &Paths) {
    let config = load(paths);
    for provider in [Provider::Glm, Provider::Minimax, Provider::Deepseek, Provider::Bedrock] {
        let file = session_file(provider).expect("not Claude");
        if paths.app.join(file).exists() || config.connected(provider) {
            let _ = write_session(paths, provider);
        }
    }
}

/// Once, on a Mac where the old global switch left GLM in `~/.claude/settings.json`: the file goes back to Claude and
/// GLM becomes the default (Pult starts every session with its project's models). `true` — moved over.
pub fn migrate_global(paths: &Paths) -> bool {
    if current(paths) != Provider::Glm || !load(paths).has_key() {
        return false;
    }
    if write_session(paths, Provider::Glm).is_err() {
        return false;
    }
    if apply(paths, Provider::Claude).is_err() {
        return false;
    }
    let mut config = load(paths);
    config.default_glm = true;
    let _ = save(paths, &config);
    true
}

/// Names that matter in the shell environment.
pub const SHELL_NAMES: [&str; 3] = ["ANTHROPIC_BASE_URL", "ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN"];

/// Names that send Claude Code to Bedrock from the shell: then every project goes there, Claude's too (the company's
/// instruction tells people to put them in `~/.zshrc`).
pub const BEDROCK_SHELL_NAMES: [&str; 2] = ["CLAUDE_CODE_USE_BEDROCK", "AWS_BEARER_TOKEN_BEDROCK"];

/// `model` in the Claude Code settings: a full Claude name doesn't work through GLM or MiniMax.
pub fn pinned_claude_model(paths: &Paths) -> Option<String> {
    let settings = read_settings(paths).ok()?;
    let model = settings.get("model")?.as_str()?;
    let lower = model.to_lowercase();
    (lower.starts_with("claude-") || lower.contains("claude-")).then(|| model.to_string())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyCheck {
    Valid,
    Rejected,
    Offline,
    /// MiniMax accepts the key, but a request has nothing to charge (HTTP 402).
    NoBalance,
}

fn check_agent() -> ureq::Agent {
    crate::http::builder()
        .timeout_global(Some(Duration::from_secs(15)))
        .http_status_as_error(false)
        .build()
        .into()
}

/// Whether Z.ai accepts the key: the list of models is requested with it. Blocking — run it in the background.
pub fn check_key(plan: Plan, key: &str) -> KeyCheck {
    classify(check_agent().get(plan.models_url()).header("Authorization", format!("Bearer {}", key.trim())).call().map(|response| response.status().as_u16()))
}

/// Whether MiniMax will work with the key. Blocking — run it in the background.
///
/// First its Anthropic list of models is requested with it (a wrong key gets 401) — but the list is no judge of the
/// key's kind: it answers 200 to an M Plan key and to a standard platform key alike, and the two aren't
/// interchangeable. The M Plan quota and Credits are spent by the M Plan key only; a session holding a platform key
/// is refused by every real request, with nothing to charge. So a key the list accepts makes the smallest request a
/// session can make — a refusal to charge it means the key won't work. The trial costs a few tokens of what the key
/// pays with; "the key is valid" always means a real request went through.
pub fn check_minimax_key(key: &str) -> KeyCheck {
    let agent = check_agent();
    let request = agent.get(MINIMAX_MODELS_URL).header("X-Api-Key", key.trim()).header("anthropic-version", "2023-06-01");
    let listed = classify(request.call().map(|response| response.status().as_u16()));
    if listed != KeyCheck::Valid {
        return listed;
    }
    let body = json!({"model": MINIMAX_MODEL, "max_tokens": MINIMAX_TRIAL_TOKENS, "messages": [{"role": "user", "content": "Say OK"}]}).to_string();
    let request = agent
        .post(MINIMAX_TRIAL_URL)
        .header("Authorization", format!("Bearer {}", key.trim()))
        .header("anthropic-version", "2023-06-01")
        .content_type("application/json")
        .send(body);
    classify_trial(request.map(|response| response.status().as_u16()))
}

/// Whether DeepSeek will work with the key. Blocking — run it in the background. The account's balance is asked with
/// the key: 401 — a wrong key; `is_available: false` — nothing to pay with (every request would get 402). Nothing is
/// charged for the question.
pub fn check_deepseek_key(key: &str) -> KeyCheck {
    let request = check_agent().get(DEEPSEEK_BALANCE_URL).header("Authorization", format!("Bearer {}", key.trim()));
    let Ok(mut response) = request.call() else {
        return KeyCheck::Offline;
    };
    let status = response.status().as_u16();
    if status != 200 {
        return classify::<()>(Ok(status));
    }
    let body = response.body_mut().read_to_string().ok().and_then(|text| serde_json::from_str::<Value>(&text).ok());
    deepseek_verdict(body.as_ref())
}

/// What the balance answer says about the key: `is_available: false` — nothing to pay with; otherwise it works.
fn deepseek_verdict(body: Option<&Value>) -> KeyCheck {
    match body.and_then(|body| body.get("is_available")).and_then(Value::as_bool) {
        Some(false) => KeyCheck::NoBalance,
        _ => KeyCheck::Valid,
    }
}

/// The verdict of the trial request. Two answers are about the key: a refusal to charge it, and a refusal of the key
/// itself. Anything else — a limit, a whim of the model, no answer in time — leaves the verdict of the list in force.
fn classify_trial<E>(status: Result<u16, E>) -> KeyCheck {
    match status {
        Ok(402) => KeyCheck::NoBalance,
        Ok(401 | 403) => KeyCheck::Rejected,
        _ => KeyCheck::Valid,
    }
}

/// What a check of a Bedrock model found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModelCheck {
    /// A request went through.
    Open,
    /// AWS lists the model, but the account can't use it: no Marketplace subscription, or the id isn't served here.
    Closed,
    /// The key itself was refused.
    Rejected,
    /// No answer that says anything.
    Offline,
}

/// What checking a Bedrock key found: the key, the models AWS lists for it, and the checks of the two models in effect.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BedrockCheck {
    pub key: KeyCheck,
    pub models: Vec<BedrockModel>,
    pub main: Option<ModelCheck>,
    pub small: Option<ModelCheck>,
}

fn bedrock_control(region: &str) -> String {
    format!("https://bedrock.{region}.amazonaws.com")
}

/// Whether Bedrock accepts the key in `region`, and which Claude models it offers there. Blocking — run it in the
/// background. The list (free) says whether the key is a key; then the two models in effect get the smallest request a
/// session makes, which says whether they can be called with it (a closed model costs nothing).
pub fn check_bedrock_key(key: &str, region: &str, main: &str, small: &str) -> BedrockCheck {
    let agent = check_agent();
    let get = |path: &str| -> Result<(u16, Option<Value>), ()> {
        let request = agent.get(format!("{}{path}", bedrock_control(region))).header("Authorization", format!("Bearer {}", key.trim()));
        let mut response = request.call().map_err(|_| ())?;
        let status = response.status().as_u16();
        let body = response.body_mut().read_to_string().ok().and_then(|text| serde_json::from_str::<Value>(&text).ok());
        Ok((status, body))
    };
    let listed = get("/foundation-models");
    let verdict = classify(listed.as_ref().map(|(status, _)| *status));
    if verdict != KeyCheck::Valid {
        return BedrockCheck { key: verdict, models: Vec::new(), main: None, small: None };
    }
    let profiles = get("/inference-profiles?typeEquals=SYSTEM_DEFINED&maxResults=1000").ok().and_then(|(status, body)| (status == 200).then_some(body).flatten());
    let models = listed.ok().and_then(|(_, body)| body).map(|body| bedrock_models(&body, profiles.as_ref(), region)).unwrap_or_default();
    let probe = Bedrock { region: region.into(), models: models.clone(), main: main.into(), small: small.into(), ..Bedrock::default() };
    let small = check_bedrock_model(key, region, &probe.small_model());
    let verdict = if small == ModelCheck::Rejected { KeyCheck::Rejected } else { KeyCheck::Valid };
    if verdict != KeyCheck::Valid {
        return BedrockCheck { key: verdict, models, main: None, small: Some(small) };
    }
    let mut models = models;
    try_every_model(key, region, &mut models);
    let main_id = probe.main_model();
    let main = models
        .iter()
        .find(|model| model.id == main_id)
        .map(|model| if model.closed { ModelCheck::Closed } else { ModelCheck::Open })
        .unwrap_or_else(|| check_bedrock_model(key, region, &main_id));
    BedrockCheck { key: verdict, models, main: Some(main), small: Some(small) }
}

/// Try every listed model with the key, a few at a time, and mark the ones the account can't use. A model that didn't
/// answer keeps its mark. A closed model costs nothing; an open one, a few tokens of the company's money.
pub fn try_every_model(key: &str, region: &str, models: &mut [BedrockModel]) {
    for batch in models.chunks_mut(4) {
        std::thread::scope(|scope| {
            for model in batch.iter_mut() {
                scope.spawn(move || match check_bedrock_model(key, region, &model.id) {
                    ModelCheck::Open => model.closed = false,
                    ModelCheck::Closed => model.closed = true,
                    ModelCheck::Rejected | ModelCheck::Offline => {}
                });
            }
        });
    }
}

/// Try every model of the saved Bedrock key again and save the marks — once a day, so a model the company opens
/// stops being greyed out by itself. Blocking. `true` — something was saved.
pub fn refresh_bedrock_access(paths: &Paths) -> bool {
    let mut config = load(paths);
    let bedrock = &mut config.bedrock;
    if bedrock.key.trim().is_empty() || bedrock.models.is_empty() {
        return false;
    }
    let (key, region) = (bedrock.key.trim().to_string(), bedrock.region.trim().to_string());
    try_every_model(&key, &region, &mut bedrock.models);
    bedrock.checked_at = now_secs();
    save(paths, &config).is_ok()
}

/// Whether the models were tried more than a day ago.
pub fn bedrock_access_stale(paths: &Paths) -> bool {
    let config = load(paths);
    config.connected(Provider::Bedrock) && now_secs().saturating_sub(config.bedrock.checked_at) > 24 * 60 * 60
}

fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|time| time.as_secs()).unwrap_or(0)
}

/// Whether `model` can be called with the key: the smallest request a session makes. Blocking. It costs a few tokens
/// of the company's money when the model is open.
pub fn check_bedrock_model(key: &str, region: &str, model: &str) -> ModelCheck {
    // Another maker's model is checked the way its sessions will call it: OpenAI's format; Claude by Converse.
    let (url, body) = if is_claude_id(model) {
        (
            format!("https://bedrock-runtime.{region}.amazonaws.com/model/{}/converse", model.replace(':', "%3A")),
            json!({"messages": [{"role": "user", "content": [{"text": "Reply with exactly: OK"}]}], "inferenceConfig": {"maxTokens": BEDROCK_TRIAL_TOKENS}}),
        )
    } else {
        (
            format!("https://bedrock-runtime.{region}.amazonaws.com/openai/v1/chat/completions"),
            json!({"model": model, "max_tokens": BEDROCK_TRIAL_TOKENS, "messages": [{"role": "user", "content": "Reply with exactly: OK"}]}),
        )
    };
    // "Too many requests" says nothing about access: it is asked again, and if it stays, nothing is known.
    for attempt in 0..3 {
        if attempt > 0 {
            std::thread::sleep(Duration::from_secs(2 * attempt));
        }
        let request = check_agent().post(&url).header("Authorization", format!("Bearer {}", key.trim())).content_type("application/json").send(body.to_string());
        let Ok(mut response) = request else {
            return ModelCheck::Offline;
        };
        let status = response.status().as_u16();
        let text = response.body_mut().read_to_string().unwrap_or_default();
        match bedrock_model_verdict(status, &text) {
            ModelCheck::Offline if status == 429 || text.to_ascii_lowercase().contains("throttl") => continue,
            verdict => return verdict,
        }
    }
    ModelCheck::Offline
}

/// What Bedrock's answer to a model request says. 403 is two things: a model the account has no subscription for
/// ("Model access is denied …", the Marketplace) and a refused key; 400 is an id the region doesn't serve.
fn bedrock_model_verdict(status: u16, body: &str) -> ModelCheck {
    let lower = body.to_ascii_lowercase();
    match status {
        200..=299 => ModelCheck::Open,
        429 => ModelCheck::Offline,
        403 if lower.contains("model access is denied") || lower.contains("marketplace") || lower.contains("not available for this account") => {
            ModelCheck::Closed
        }
        400 | 404 if lower.contains("model") => ModelCheck::Closed,
        401 | 403 => ModelCheck::Rejected,
        _ if lower.contains("throttl") => ModelCheck::Offline,
        _ => ModelCheck::Offline,
    }
}

/// The Claude models of AWS's answers: one per foundation model, called through the region's own inference profile
/// where there is one, else the global one, else directly. Ordered Opus, Sonnet, Haiku, Fable, newest first, the ones
/// AWS is retiring last.
pub fn bedrock_models(listed: &Value, profiles: Option<&Value>, region: &str) -> Vec<BedrockModel> {
    let profile_ids: Vec<String> = profiles
        .and_then(|profiles| profiles.get("inferenceProfileSummaries"))
        .and_then(Value::as_array)
        .map(|list| list.iter().filter_map(|profile| profile.get("inferenceProfileId")?.as_str().map(str::to_string)).collect())
        .unwrap_or_default();
    let geo = geo_prefix(region);
    let mut models: Vec<BedrockModel> = listed
        .get("modelSummaries")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(|model| {
                    let base = model.get("modelId")?.as_str()?;
                    // Claude, and the other makers' models AWS serves in OpenAI's format (Pult translates).
                    let other = !base.starts_with("anthropic.");
                    let chat = model.pointer("/inferenceAPIsSupported/openAiChatCompletions").and_then(Value::as_bool) == Some(true);
                    let text = model.get("outputModalities").and_then(Value::as_array).is_some_and(|list| list.iter().any(|m| m == "TEXT"));
                    if other && !(chat && text) {
                        return None;
                    }
                    let name = model.get("modelName").and_then(Value::as_str).unwrap_or(base).to_string();
                    let legacy = model.pointer("/modelLifecycle/status").and_then(Value::as_str) == Some("LEGACY");
                    let ids: Vec<&String> = profile_ids.iter().filter(|id| id.split_once('.').is_some_and(|(_, rest)| rest == base)).collect();
                    let id = ids
                        .iter()
                        .find(|id| id.starts_with(geo))
                        .or_else(|| ids.iter().find(|id| !id.starts_with("global.")))
                        .or_else(|| ids.iter().find(|id| id.starts_with("global.")))
                        .map(|id| (*id).clone());
                    // Without a profile, only a model AWS serves directly can be called.
                    let direct = model.get("inferenceTypesSupported").and_then(Value::as_array).is_none_or(|list| list.iter().any(|t| t == "ON_DEMAND"));
                    let id = match id {
                        Some(id) => id,
                        None if direct || !other => base.to_string(),
                        None => return None,
                    };
                    Some(BedrockModel { id, name, legacy, other, closed: false })
                })
                .collect()
        })
        .unwrap_or_default();
    let family = |name: &str| {
        let lower = name.to_lowercase();
        ["opus", "sonnet", "haiku", "fable"].iter().position(|family| lower.contains(family)).unwrap_or(4)
    };
    let version = |name: &str| -> Vec<u32> {
        name.split(|c: char| !c.is_ascii_digit() && c != '.').filter(|part| !part.is_empty()).flat_map(|part| part.split('.').filter_map(|n| n.parse().ok())).collect()
    };
    let maker = |name: &str| name.split([' ', '-']).next().unwrap_or("").to_lowercase();
    models.sort_by(|a, b| {
        let key = |m: &BedrockModel| (m.other, m.legacy, family(&m.name), if m.other { maker(&m.name) } else { String::new() });
        key(a).cmp(&key(b)).then_with(|| version(&b.name).cmp(&version(&a.name))).then_with(|| a.name.cmp(&b.name))
    });
    models.dedup_by(|a, b| a.id == b.id);
    models
}

fn classify<E>(status: Result<u16, E>) -> KeyCheck {
    match status {
        Ok(200..=299) => KeyCheck::Valid,
        Ok(401 | 403) => KeyCheck::Rejected,
        // 4xx/5xx other than a refusal of the key, or no answer at all: the key itself wasn't judged.
        Ok(_) | Err(_) => KeyCheck::Offline,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(tag: &str) -> Paths {
        let base = std::env::temp_dir().join(format!("pult-models-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let paths = Paths { claude: base.join(".claude"), app: base.join("app"), root: base.join("root"), home: base.clone() };
        fs::create_dir_all(&paths.claude).unwrap();
        paths
    }

    fn settings(paths: &Paths) -> Value {
        serde_json::from_str(&fs::read_to_string(settings_path(paths)).unwrap()).unwrap()
    }

    fn with_key(paths: &Paths) -> Config {
        let config = Config { key: "sk-test".into(), ..Config::default() };
        save(paths, &config).unwrap();
        config
    }

    #[test]
    fn a_glm_project_gets_its_own_settings_file_and_claude_the_shared_checkout() {
        let paths = scratch("session");
        assert_eq!(session_flag(&paths, Provider::Claude).unwrap(), crate::sessions::SHARED_CHECKOUT[1]);
        assert!(session_flag(&paths, Provider::Glm).is_err(), "no key — no GLM");
        with_key(&paths);
        let flag = session_flag(&paths, Provider::Glm).unwrap();
        assert!(flag.ends_with(GLM_SESSION), "the GLM flag is the session file");
        let file: Value = serde_json::from_str(&fs::read_to_string(&flag).unwrap()).unwrap();
        assert_eq!(file["worktree"]["bgIsolation"], "none");
        assert_eq!(file["env"]["ANTHROPIC_BASE_URL"], "https://api.z.ai/api/anthropic");
        assert_eq!(file["env"]["ANTHROPIC_AUTH_TOKEN"], "sk-test");
        let mode = std::os::unix::fs::PermissionsExt::mode(&fs::metadata(&flag).unwrap().permissions()) & 0o777;
        assert_eq!(mode, 0o600, "the file holds the key");
        // Claude Code's own settings stay untouched.
        assert!(!settings_path(&paths).exists());
    }

    #[test]
    fn a_minimax_project_gets_the_m_plan_settings() {
        let paths = scratch("minimax");
        assert!(session_flag(&paths, Provider::Minimax).is_err(), "no key — no MiniMax");
        let mut config = with_key(&paths);
        assert!(session_flag(&paths, Provider::Minimax).is_err(), "the GLM key is not MiniMax's");
        config.minimax.key = " mm-test ".into();
        save(&paths, &config).unwrap();
        let flag = session_flag(&paths, Provider::Minimax).unwrap();
        assert!(flag.ends_with(MINIMAX_SESSION));
        let file: Value = serde_json::from_str(&fs::read_to_string(&flag).unwrap()).unwrap();
        let env = &file["env"];
        assert_eq!(file["worktree"]["bgIsolation"], "none");
        assert_eq!(env["ANTHROPIC_BASE_URL"], "https://api.minimax.io/anthropic");
        assert_eq!(env["ANTHROPIC_AUTH_TOKEN"], "mm-test");
        for name in ["ANTHROPIC_MODEL", "ANTHROPIC_DEFAULT_OPUS_MODEL", "ANTHROPIC_DEFAULT_SONNET_MODEL", "ANTHROPIC_DEFAULT_HAIKU_MODEL"] {
            assert_eq!(env[name], "MiniMax-M4[1m]", "{name}");
        }
        assert_eq!(env["CLAUDE_CODE_AUTO_COMPACT_WINDOW"], "1000000");
        assert!(env.get("CLAUDE_CODE_EFFORT_LEVEL").is_none(), "the effort is the person's choice");
        assert!(env.get("ANTHROPIC_API_KEY").is_none());
        let mode = std::os::unix::fs::PermissionsExt::mode(&fs::metadata(&flag).unwrap().permissions()) & 0o777;
        assert_eq!(mode, 0o600);
        // The GLM file is the GLM key's; refreshing rewrites both, disconnecting MiniMax removes only its own.
        refresh_sessions(&paths);
        assert!(paths.app.join(GLM_SESSION).exists());
        disconnect(&paths, Provider::Minimax).unwrap();
        assert!(!paths.app.join(MINIMAX_SESSION).exists());
        assert!(paths.app.join(GLM_SESSION).exists());
        let after = load(&paths);
        assert!(!after.connected(Provider::Minimax));
        assert!(after.connected(Provider::Glm), "GLM stays");
        assert!(!after.disconnected, "the helper flag is GLM's");
    }

    #[test]
    fn the_key_minimaxs_setup_wrote_is_adopted_once() {
        let paths = scratch("mmadopt");
        assert!(!adopt_minimax_key(&paths), "no settings file");
        fs::write(settings_path(&paths), json!({"env": {"ANTHROPIC_BASE_URL": "https://api.z.ai/api/anthropic", "ANTHROPIC_AUTH_TOKEN": "zai"}}).to_string()).unwrap();
        assert!(!adopt_minimax_key(&paths), "not MiniMax's");
        let file = json!({"env": {"ANTHROPIC_BASE_URL": "https://api.minimax.io/anthropic", "ANTHROPIC_AUTH_TOKEN": "mm-key"}});
        fs::write(settings_path(&paths), file.to_string()).unwrap();
        assert!(adopt_minimax_key(&paths));
        assert_eq!(load(&paths).minimax.key, "mm-key");
        assert!(!adopt_minimax_key(&paths), "once");
        assert_eq!(settings(&paths), file, "the file is left alone");
    }

    #[test]
    fn a_bedrock_project_gets_claude_codes_bedrock_mode() {
        let paths = scratch("bedrock");
        assert!(session_flag(&paths, Provider::Bedrock).is_err(), "no key — no Bedrock");
        let mut config = Config::default();
        config.bedrock.key = " ABSK-test ".into();
        save(&paths, &config).unwrap();
        let flag = session_flag(&paths, Provider::Bedrock).unwrap();
        assert!(flag.ends_with(BEDROCK_SESSION));
        let file: Value = serde_json::from_str(&fs::read_to_string(&flag).unwrap()).unwrap();
        let env = &file["env"];
        assert_eq!(file["worktree"]["bgIsolation"], "none");
        assert_eq!(env["CLAUDE_CODE_USE_BEDROCK"], "1");
        assert_eq!(env["AWS_REGION"], "eu-central-1");
        assert_eq!(env["AWS_BEARER_TOKEN_BEDROCK"], "ABSK-test");
        // Nothing listed yet: the known models, Sonnet 5 and Haiku 5.5 by default.
        assert_eq!(env["ANTHROPIC_MODEL"], "eu.anthropic.claude-sonnet-5");
        assert_eq!(env["ANTHROPIC_DEFAULT_OPUS_MODEL"], "eu.anthropic.claude-sonnet-5");
        assert_eq!(env["ANTHROPIC_DEFAULT_HAIKU_MODEL"], "eu.anthropic.claude-haiku-5-5");
        assert_eq!(env["CLAUDE_CODE_SUBAGENT_MODEL"], "eu.anthropic.claude-haiku-5-5");
        assert!(env.get("ANTHROPIC_BASE_URL").is_none());
        let mode = std::os::unix::fs::PermissionsExt::mode(&fs::metadata(&flag).unwrap().permissions()) & 0o777;
        assert_eq!(mode, 0o600, "the file holds the key");
        // A chosen model the list no longer has falls back to the default.
        config.bedrock.main = "global.anthropic.claude-fable-5-2".into();
        config.bedrock.small = "eu.anthropic.claude-gone".into();
        save(&paths, &config).unwrap();
        let file: Value = serde_json::from_str(&fs::read_to_string(session_flag(&paths, Provider::Bedrock).unwrap()).unwrap()).unwrap();
        assert_eq!(file["env"]["ANTHROPIC_MODEL"], "global.anthropic.claude-fable-5-2");
        assert_eq!(file["env"]["ANTHROPIC_DEFAULT_HAIKU_MODEL"], "eu.anthropic.claude-haiku-5-5");
        assert_eq!(provider_of_model("eu.anthropic.claude-sonnet-5"), Provider::Bedrock);
        assert_eq!(provider_of_model("global.anthropic.claude-fable-5-2"), Provider::Bedrock);
        assert_eq!(provider_from_key(provider_key(Provider::Bedrock)), Some(Provider::Bedrock));
        disconnect(&paths, Provider::Bedrock).unwrap();
        assert!(!paths.app.join(BEDROCK_SESSION).exists());
        assert!(!load(&paths).connected(Provider::Bedrock));
    }

    #[test]
    fn bedrocks_list_becomes_the_menu() {
        let listed = json!({"modelSummaries": [
            {"modelId": "anthropic.claude-haiku-5-5", "modelName": "Claude Haiku 5.5", "modelLifecycle": {"status": "ACTIVE"}},
            {"modelId": "anthropic.claude-sonnet-4-5-20250929-v1:0", "modelName": "Claude Sonnet 4.5", "modelLifecycle": {"status": "LEGACY"}},
            {"modelId": "anthropic.claude-fable-5-2", "modelName": "Claude Fable 5.2", "modelLifecycle": {"status": "ACTIVE"}},
            {"modelId": "anthropic.claude-sonnet-5", "modelName": "Claude Sonnet 5", "modelLifecycle": {"status": "ACTIVE"}},
            {"modelId": "anthropic.claude-sonnet-5-5", "modelName": "Claude Sonnet 5.5", "modelLifecycle": {"status": "ACTIVE"}},
            {"modelId": "anthropic.claude-opus-5", "modelName": "Claude Opus 5", "modelLifecycle": {"status": "ACTIVE"}},
            {"modelId": "meta.llama", "modelName": "Llama", "modelLifecycle": {"status": "ACTIVE"}}
        ]});
        let profiles = json!({"inferenceProfileSummaries": [
            {"inferenceProfileId": "eu.anthropic.claude-sonnet-5"},
            {"inferenceProfileId": "global.anthropic.claude-sonnet-5"},
            {"inferenceProfileId": "eu.anthropic.claude-sonnet-5-5"},
            {"inferenceProfileId": "global.anthropic.claude-fable-5-2"},
            {"inferenceProfileId": "eu.anthropic.claude-haiku-5-5"},
            {"inferenceProfileId": "eu.anthropic.claude-sonnet-4-5-20250929-v1:0"},
            {"inferenceProfileId": "us.anthropic.claude-opus-5"}
        ]});
        let models = bedrock_models(&listed, Some(&profiles), "eu-central-1");
        let ids: Vec<&str> = models.iter().map(|model| model.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "us.anthropic.claude-opus-5",
                "eu.anthropic.claude-sonnet-5-5",
                "eu.anthropic.claude-sonnet-5",
                "eu.anthropic.claude-haiku-5-5",
                "global.anthropic.claude-fable-5-2",
                "eu.anthropic.claude-sonnet-4-5-20250929-v1:0",
            ]
        );
        assert!(models.last().unwrap().legacy);
        let bedrock = Bedrock { models, ..Bedrock::default() };
        assert_eq!(bedrock.main_model(), "eu.anthropic.claude-sonnet-5");
        assert_eq!(bedrock.small_model(), "eu.anthropic.claude-haiku-5-5");
    }

    #[test]
    fn other_makers_models_join_the_list_and_keep_to_their_kind() {
        let listed = json!({"modelSummaries": [
            {"modelId": "anthropic.claude-haiku-5-5", "modelName": "Claude Haiku 5.5", "modelLifecycle": {"status": "ACTIVE"}},
            {"modelId": "anthropic.claude-sonnet-5", "modelName": "Claude Sonnet 5", "modelLifecycle": {"status": "ACTIVE"}},
            {"modelId": "qwen.qwen3-coder-30b-a3b-v1:0", "modelName": "Qwen3-Coder-30B-A3B-Instruct", "outputModalities": ["TEXT"],
             "inferenceTypesSupported": ["ON_DEMAND"], "inferenceAPIsSupported": {"openAiChatCompletions": true}},
            {"modelId": "zai.glm-5.4", "modelName": "GLM 5.4", "outputModalities": ["TEXT"],
             "inferenceTypesSupported": ["INFERENCE_PROFILE"], "inferenceAPIsSupported": {"openAiChatCompletions": true}},
            {"modelId": "moonshotai.kimi-k3", "modelName": "Kimi K3", "outputModalities": ["TEXT"],
             "inferenceTypesSupported": ["INFERENCE_PROFILE"], "inferenceAPIsSupported": {"openAiChatCompletions": true}},
            {"modelId": "amazon.rerank-v1:0", "modelName": "Rerank 1.0", "outputModalities": ["TEXT"],
             "inferenceTypesSupported": ["ON_DEMAND"], "inferenceAPIsSupported": {"openAiChatCompletions": false}}
        ]});
        let profiles = json!({"inferenceProfileSummaries": [
            {"inferenceProfileId": "eu.anthropic.claude-sonnet-5"}, {"inferenceProfileId": "eu.anthropic.claude-haiku-5-5"},
            {"inferenceProfileId": "global.zai.glm-5.4"}
        ]});
        let models = bedrock_models(&listed, Some(&profiles), "eu-central-1");
        let ids: Vec<(&str, bool)> = models.iter().map(|model| (model.id.as_str(), model.other)).collect();
        // Kimi has no profile here and isn't served directly: it can't be called, so it isn't offered.
        assert_eq!(
            ids,
            [
                ("eu.anthropic.claude-sonnet-5", false),
                ("eu.anthropic.claude-haiku-5-5", false),
                ("global.zai.glm-5.4", true),
                ("qwen.qwen3-coder-30b-a3b-v1:0", true),
            ]
        );
        let mut bedrock = Bedrock { models, ..Bedrock::default() };
        assert!(!bedrock.through_pult());
        bedrock.main = "qwen.qwen3-coder-30b-a3b-v1:0".into();
        assert!(bedrock.through_pult());
        assert_eq!(bedrock.small_model(), "qwen.qwen3-coder-30b-a3b-v1:0", "a Claude light model doesn't go with another maker's main");
        bedrock.small = "global.zai.glm-5.4".into();
        assert_eq!(bedrock.small_model(), "global.zai.glm-5.4");
        bedrock.main = "eu.anthropic.claude-sonnet-5".into();
        assert_eq!(bedrock.small_model(), "eu.anthropic.claude-haiku-5-5", "and the other way round");
        for id in ["qwen.qwen3-coder-30b-a3b-v1:0", "minimax.minimax-m2.5", "global.zai.glm-5.4", "eu.anthropic.claude-sonnet-5"] {
            assert_eq!(provider_of_model(id), Provider::Bedrock, "{id}");
        }
        assert_eq!(provider_of_model("glm-5.4[1m]"), Provider::Glm);
        assert_eq!(provider_of_model("MiniMax-M4[1m]"), Provider::Minimax);
    }

    #[test]
    fn a_project_on_another_makers_model_talks_to_pults_address() {
        let paths = scratch("bedrock-pult");
        let mut config = Config::default();
        config.bedrock.key = "ABSK-test".into();
        config.bedrock.main = "qwen.qwen3-coder-30b-a3b-v1:0".into();
        save(&paths, &config).unwrap();
        let file: Value = serde_json::from_str(&fs::read_to_string(session_flag(&paths, Provider::Bedrock).unwrap()).unwrap()).unwrap();
        let env = &file["env"];
        let route = crate::bedrock_route::ensure().unwrap();
        assert_eq!(env["ANTHROPIC_BASE_URL"], route.base_url());
        assert_eq!(env["ANTHROPIC_AUTH_TOKEN"], route.token);
        assert_eq!(env["CLAUDE_CODE_USE_BEDROCK"], "0");
        assert_eq!(env["ANTHROPIC_MODEL"], "qwen.qwen3-coder-30b-a3b-v1:0");
        assert!(env.get("AWS_BEARER_TOKEN_BEDROCK").is_none(), "the company's key stays in Pult");
    }

    #[test]
    fn bedrocks_refusals_are_told_apart() {
        // Both as AWS answered for the company's key on 20.12.2026.
        let payment = "{\"message\":\"Model access is denied due to INVALID_PAYMENT_INSTRUMENT:A valid payment instrument must be provided.. Your AWS Marketplace subscription for this model cannot be completed at this time.\"}";
        let subscribe = "{\"message\":\"Model access is denied due to IAM user or service role is not authorized to perform the required AWS Marketplace actions\"}";
        assert_eq!(bedrock_model_verdict(403, payment), ModelCheck::Closed);
        assert_eq!(bedrock_model_verdict(403, subscribe), ModelCheck::Closed);
        let unavailable = "{\"error\":{\"message\":\"zai.glm-5.4 is not available for this account. You can explore other available models on Amazon Bedrock.\"}}";
        assert_eq!(bedrock_model_verdict(403, unavailable), ModelCheck::Closed);
        assert_eq!(bedrock_model_verdict(403, "{\"Message\":\"Invalid API Key format: Base64 decoding failed\"}"), ModelCheck::Rejected);
        assert_eq!(bedrock_model_verdict(400, "{\"message\":\"The provided model identifier is invalid.\"}"), ModelCheck::Closed);
        assert_eq!(bedrock_model_verdict(429, ""), ModelCheck::Offline, "too many requests says nothing about access");
        let use_case = "{\"message\":\"Model use case details have not been submitted for this account. Fill out the Anthropic use case details form before using the model.\"}";
        assert_eq!(bedrock_model_verdict(404, use_case), ModelCheck::Closed);
        assert_eq!(bedrock_model_verdict(200, "{}"), ModelCheck::Open);
        assert_eq!(bedrock_model_verdict(503, ""), ModelCheck::Offline);
    }

    /// `PULT_BEDROCK_KEY=<key> cargo test live_bedrock_key_check -- --ignored --nocapture`: the free list, then one
    /// request of 16 tokens to the light model (paid when the model is open).
    #[test]
    #[ignore]
    fn live_bedrock_key_check() {
        let key = std::env::var("PULT_BEDROCK_KEY").expect("PULT_BEDROCK_KEY");
        let check = check_bedrock_key(&key, BEDROCK_REGION, "", "");
        println!("key: {:?}, main model: {:?}, light model: {:?}", check.key, check.main, check.small);
        for model in &check.models {
            println!("{} — {}{}{}", model.name, model.id, if model.legacy { " (legacy)" } else { "" }, if model.closed { " CLOSED" } else { "" });
        }
    }

    #[test]
    fn a_model_name_says_whose_it_is() {
        assert_eq!(provider_of_model("glm-5.4[1m]"), Provider::Glm);
        assert_eq!(provider_of_model("MiniMax-M4[1m]"), Provider::Minimax);
        assert_eq!(provider_of_model("claude-opus-5-5"), Provider::Claude);
        assert_eq!(provider_of_model("opus"), Provider::Claude);
        assert_eq!(provider_from_key(provider_key(Provider::Minimax)), Some(Provider::Minimax));
    }

    #[test]
    fn a_key_the_list_accepts_is_judged_by_a_real_request() {
        assert_eq!(classify_trial::<()>(Ok(402)), KeyCheck::NoBalance);
        assert_eq!(classify_trial::<()>(Ok(401)), KeyCheck::Rejected);
        assert_eq!(classify_trial::<()>(Ok(403)), KeyCheck::Rejected);
        // A limit, a whim of the model, no answer in time: nothing about the key.
        for status in [200, 400, 404, 429, 500] {
            assert_eq!(classify_trial::<()>(Ok(status)), KeyCheck::Valid, "{status}");
        }
        assert_eq!(classify_trial::<()>(Err(())), KeyCheck::Valid);
    }

    /// `PULT_MINIMAX_KEY=<key>` — the real MiniMax, both steps. Prints the verdict, never the key.
    #[test]
    #[ignore]
    fn live_minimax_key_check() {
        let Ok(key) = std::env::var("PULT_MINIMAX_KEY") else { return };
        println!("{:?}", check_minimax_key(&key));
    }

    #[test]
    fn a_deepseek_project_gets_flash() {
        let paths = scratch("deepseek");
        assert!(session_flag(&paths, Provider::Deepseek).is_err(), "no key — no DeepSeek");
        let mut config = load(&paths);
        config.deepseek.key = " ds-test ".into();
        save(&paths, &config).unwrap();
        let flag = session_flag(&paths, Provider::Deepseek).unwrap();
        assert!(flag.ends_with(DEEPSEEK_SESSION));
        let written: Value = serde_json::from_str(&fs::read_to_string(&flag).unwrap()).unwrap();
        let env = &written["env"];
        assert_eq!(env["ANTHROPIC_BASE_URL"], "https://api.deepseek.com/anthropic");
        assert_eq!(env["ANTHROPIC_AUTH_TOKEN"], "ds-test");
        assert_eq!(env["ANTHROPIC_MODEL"], "deepseek-flash[1m]");
        assert_eq!(env["ANTHROPIC_DEFAULT_OPUS_MODEL"], "deepseek-flash[1m]");
        assert_eq!(env["ANTHROPIC_DEFAULT_HAIKU_MODEL"], "deepseek-flash");
        assert_eq!(env["CLAUDE_CODE_SUBAGENT_MODEL"], "deepseek-flash");
        assert_eq!(env["CLAUDE_CODE_AUTO_COMPACT_WINDOW"], "1000000");
        assert_eq!(written["worktree"]["bgIsolation"], "none", "sessions of a project share the checkout");
        assert_eq!(provider_of_model("deepseek-flash[1m]"), Provider::Deepseek);
        assert_eq!(provider_from_key(provider_key(Provider::Deepseek)), Some(Provider::Deepseek));
        disconnect(&paths, Provider::Deepseek).unwrap();
        assert!(!paths.app.join(DEEPSEEK_SESSION).exists());
        assert!(!load(&paths).connected(Provider::Deepseek));
        assert_eq!(deepseek_verdict(Some(&json!({"is_available": false}))), KeyCheck::NoBalance);
        assert_eq!(deepseek_verdict(Some(&json!({"is_available": true}))), KeyCheck::Valid);
    }

    /// `PULT_DEEPSEEK_KEY=<key>` — the real DeepSeek. Prints the verdict, never the key.
    #[test]
    #[ignore]
    fn live_deepseek_key_check() {
        let Ok(key) = std::env::var("PULT_DEEPSEEK_KEY") else { return };
        println!("{:?}", check_deepseek_key(&key));
    }

    #[test]
    fn an_old_models_file_reads_without_minimax() {
        let paths = scratch("oldfile");
        fs::create_dir_all(&paths.app).unwrap();
        fs::write(config_path(&paths), r#"{"plan":"global","key":"sk-old","main":"glm-5.4","small":"glm-5.4"}"#).unwrap();
        let config = load(&paths);
        assert_eq!(config.key, "sk-old");
        assert!(!config.connected(Provider::Minimax));
    }

    #[test]
    fn the_old_global_glm_moves_to_a_default() {
        let paths = scratch("migrate");
        with_key(&paths);
        fs::write(settings_path(&paths), json!({"model": "opus"}).to_string()).unwrap();
        apply(&paths, Provider::Glm).unwrap();
        assert!(migrate_global(&paths));
        assert_eq!(current(&paths), Provider::Claude, "settings.json is Claude's again");
        assert_eq!(settings(&paths), json!({"model": "opus"}));
        assert!(load(&paths).default_glm);
        assert!(!migrate_global(&paths), "once");
    }

    #[test]
    fn glm_writes_what_the_utility_writes() {
        let paths = scratch("write");
        with_key(&paths);
        apply(&paths, Provider::Glm).unwrap();
        let env = settings(&paths)["env"].clone();
        assert_eq!(env["ANTHROPIC_BASE_URL"], "https://api.z.ai/api/anthropic");
        assert_eq!(env["ANTHROPIC_AUTH_TOKEN"], "sk-test");
        assert_eq!(env["ANTHROPIC_DEFAULT_SONNET_MODEL"], "glm-5.3-flash[1m]");
        assert_eq!(env["ANTHROPIC_DEFAULT_OPUS_MODEL"], "glm-5.3-flash[1m]");
        assert_eq!(env["ANTHROPIC_DEFAULT_HAIKU_MODEL"], "glm-5.3-flash[1m]");
        assert_eq!(env["CLAUDE_CODE_MAX_CONTEXT_TOKENS"], "1000000");
        assert_eq!(env["CLAUDE_CODE_AUTO_COMPACT_WINDOW"], "1000000");
        assert_eq!(current(&paths), Provider::Glm);
    }

    #[test]
    fn the_big_model_keeps_the_full_window_and_the_plan_picks_the_address() {
        let paths = scratch("plan");
        let mut config = with_key(&paths);
        config.main = "glm-5.4".into();
        config.plan = Plan::China;
        save(&paths, &config).unwrap();
        apply(&paths, Provider::Glm).unwrap();
        let env = settings(&paths)["env"].clone();
        assert_eq!(env["CLAUDE_CODE_AUTO_COMPACT_WINDOW"], "1000000");
        assert_eq!(env["ANTHROPIC_BASE_URL"], "https://open.bigmodel.cn/api/anthropic");
        assert_eq!(env["ANTHROPIC_DEFAULT_SONNET_MODEL"], "glm-5.4[1m]");
        assert_eq!(env["ANTHROPIC_DEFAULT_HAIKU_MODEL"], "glm-5.3-flash[1m]");
    }

    #[test]
    fn going_back_returns_the_users_own_values_and_leaves_the_rest_alone() {
        let paths = scratch("back");
        let before = json!({
            "model": "opus",
            "hooks": {"Stop": []},
            "env": {"CLAUDE_CODE_MAX_CONTEXT_TOKENS": "200000", "MY_OWN": "keep", "ANTHROPIC_API_KEY": "sk-mine"}
        });
        fs::write(settings_path(&paths), serde_json::to_string_pretty(&before).unwrap()).unwrap();
        with_key(&paths);
        apply(&paths, Provider::Glm).unwrap();
        let on = settings(&paths);
        assert_eq!(on["env"]["MY_OWN"], "keep");
        assert!(on["env"].get("ANTHROPIC_API_KEY").is_none(), "an API key would beat the token");
        assert_eq!(on["model"], "opus");
        apply(&paths, Provider::Claude).unwrap();
        assert_eq!(settings(&paths), before, "exactly what it was");
        assert_eq!(current(&paths), Provider::Claude);
        assert!(load(&paths).saved.is_none());
    }

    #[test]
    fn an_untouched_file_goes_back_to_having_no_env_at_all() {
        let paths = scratch("empty");
        fs::write(settings_path(&paths), r#"{"theme":"dark"}"#).unwrap();
        with_key(&paths);
        apply(&paths, Provider::Glm).unwrap();
        apply(&paths, Provider::Claude).unwrap();
        assert_eq!(settings(&paths), json!({"theme": "dark"}));
    }

    #[test]
    fn switching_to_glm_twice_does_not_save_glms_own_values_as_the_users() {
        let paths = scratch("twice");
        fs::write(settings_path(&paths), r#"{"env":{"DISABLE_TELEMETRY":"0"}}"#).unwrap();
        with_key(&paths);
        apply(&paths, Provider::Glm).unwrap();
        // The model changed in Settings and GLM is applied again.
        let mut config = load(&paths);
        config.main = "glm-5.2".into();
        save(&paths, &config).unwrap();
        apply(&paths, Provider::Glm).unwrap();
        assert_eq!(settings(&paths)["env"]["ANTHROPIC_DEFAULT_SONNET_MODEL"], "glm-5.2[1m]");
        apply(&paths, Provider::Claude).unwrap();
        assert_eq!(settings(&paths), json!({"env": {"DISABLE_TELEMETRY": "0"}}));
    }

    #[test]
    fn a_missing_key_is_refused_and_nothing_is_written() {
        let paths = scratch("nokey");
        fs::write(settings_path(&paths), r#"{"a":1}"#).unwrap();
        assert!(apply(&paths, Provider::Glm).is_err());
        assert_eq!(settings(&paths), json!({"a": 1}));
    }

    #[test]
    fn the_utility_made_setup_is_read_as_glm_and_removed_like_the_utility_does() {
        let paths = scratch("utility");
        fs::write(settings_path(&paths), r#"{"env":{"ANTHROPIC_BASE_URL":"https://api.z.ai/api/anthropic","ANTHROPIC_AUTH_TOKEN":"x","OTHER":"1"}}"#).unwrap();
        assert_eq!(current(&paths), Provider::Glm);
        apply(&paths, Provider::Claude).unwrap();
        assert_eq!(settings(&paths), json!({"env": {"OTHER": "1"}}));
    }

    #[test]
    fn a_broken_settings_file_is_not_overwritten() {
        let paths = scratch("broken");
        fs::write(settings_path(&paths), "{not json").unwrap();
        with_key(&paths);
        assert!(apply(&paths, Provider::Glm).is_err());
        assert_eq!(fs::read_to_string(settings_path(&paths)).unwrap(), "{not json");
    }

    #[test]
    fn the_first_change_keeps_a_copy_of_the_original_file() {
        let paths = scratch("backup");
        fs::write(settings_path(&paths), r#"{"a":1}"#).unwrap();
        with_key(&paths);
        apply(&paths, Provider::Glm).unwrap();
        apply(&paths, Provider::Claude).unwrap();
        apply(&paths, Provider::Glm).unwrap();
        let copy = fs::read_to_string(paths.app.join("claude-settings.bak-models.json")).unwrap();
        assert_eq!(copy, r#"{"a":1}"#, "the second change doesn't replace the original");
    }

    #[test]
    fn a_pinned_claude_model_is_noticed() {
        let paths = scratch("pinned");
        fs::write(settings_path(&paths), r#"{"model":"claude-opus-5-5"}"#).unwrap();
        assert_eq!(pinned_claude_model(&paths).as_deref(), Some("claude-opus-5-5"));
        fs::write(settings_path(&paths), r#"{"model":"opus"}"#).unwrap();
        assert!(pinned_claude_model(&paths).is_none());
    }

    #[test]
    fn the_key_the_utility_saved_is_adopted_once_and_the_utilitys_file_is_left_alone() {
        let paths = scratch("adopt");
        let helper = paths.home.join(".chelper");
        fs::create_dir_all(&helper).unwrap();
        let text = "api_key: sk-from-utility\nplan: glm_coding_plan_china\nlang: ru\n";
        fs::write(helper.join("config.yaml"), text).unwrap();
        assert!(adopt_helper_key(&paths));
        let config = load(&paths);
        assert_eq!((config.key.as_str(), config.plan), ("sk-from-utility", Plan::China));
        assert_eq!(fs::read_to_string(helper.join("config.yaml")).unwrap(), text);
        // A key entered in Pult is never replaced by the utility's.
        let mine = Config { key: "sk-mine".into(), ..config };
        save(&paths, &mine).unwrap();
        assert!(!adopt_helper_key(&paths));
        assert_eq!(load(&paths).key, "sk-mine");
    }

    #[test]
    fn no_utility_file_means_nothing_to_adopt() {
        let paths = scratch("noadopt");
        assert!(!adopt_helper_key(&paths));
        assert!(!load(&paths).has_key());
    }

    #[test]
    fn the_config_file_is_private() {
        use std::os::unix::fs::PermissionsExt as _;
        let paths = scratch("mode");
        with_key(&paths);
        let mode = fs::metadata(config_path(&paths)).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    #[test]
    fn only_a_refused_key_is_called_rejected() {
        assert_eq!(classify::<()>(Ok(200)), KeyCheck::Valid);
        assert_eq!(classify::<()>(Ok(401)), KeyCheck::Rejected);
        assert_eq!(classify::<()>(Ok(403)), KeyCheck::Rejected);
        assert_eq!(classify::<()>(Ok(500)), KeyCheck::Offline);
        assert_eq!(classify::<()>(Ok(429)), KeyCheck::Offline);
        assert_eq!(classify(Err(())), KeyCheck::Offline);
    }
}
