//! Pult's local address for Bedrock's models of other makers (GLM, Kimi, Qwen, MiniMax, GPT…).
//!
//! AWS serves those models only in OpenAI's Chat Completions format (`bedrock-runtime.<region>/openai/v1/chat/completions`);
//! Claude Code speaks only Anthropic's Messages format. Providers like GLM and DeepSeek bridge that on their own servers
//! (`…/anthropic`); for Bedrock Pult does it on this computer: a session of such a project is told
//! `ANTHROPIC_BASE_URL=http://127.0.0.1:<port>` and a token of its own, and every request is translated there with
//! `anyllm_translate` (requests, answers and their streams, tool calls included) and sent to AWS with the company's key.
//! The key never leaves Pult; the address listens on the loopback only and answers only the token.
//!
//! The server starts the first time a session needs it and lives as long as Pult — and so do the sessions, which are
//! Pult's children. The key and the region are read at every request, so a new key or region takes effect at once.

use std::{
    io::{BufRead as _, BufReader, Read, Write},
    net::{Shutdown, TcpListener, TcpStream},
    sync::OnceLock,
    time::Duration,
};

use anyllm_translate::{
    anthropic::MessageCreateRequest,
    mapping::{errors_map, message_map},
    openai::{ChatCompletionChunk, ChatCompletionResponse},
};
use serde_json::{Value, json};

/// Where the address listens and what it answers to.
#[derive(Clone, Debug)]
pub struct Route {
    pub port: u16,
    pub token: String,
}

impl Route {
    /// What a session is told as `ANTHROPIC_BASE_URL`.
    pub fn base_url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }
}

static ROUTE: OnceLock<Result<Route, String>> = OnceLock::new();

/// The address, started the first time it is asked for.
pub fn ensure() -> Result<Route, String> {
    ROUTE.get_or_init(start).clone()
}

fn start() -> Result<Route, String> {
    let listener = TcpListener::bind(("127.0.0.1", 0)).map_err(|error| error.to_string())?;
    let port = listener.local_addr().map_err(|error| error.to_string())?.port();
    let token = new_token()?;
    let expected = token.clone();
    std::thread::Builder::new()
        .name("bedrock-route".into())
        .spawn(move || {
            for stream in listener.incoming().flatten() {
                let expected = expected.clone();
                let _ = std::thread::Builder::new().name("bedrock-request".into()).spawn(move || serve(stream, &expected));
            }
        })
        .map_err(|error| error.to_string())?;
    Ok(Route { port, token })
}

/// 32 random bytes as hex: what a session must send to be answered.
fn new_token() -> Result<String, String> {
    let mut bytes = [0u8; 32];
    std::fs::File::open("/dev/urandom").and_then(|mut file| file.read_exact(&mut bytes)).map_err(|error| error.to_string())?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// One request as it came: the path, the headers (names in lower case) and the body.
struct Request {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Request {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(key, _)| key == name).map(|(_, value)| value.as_str())
    }
}

fn read_request(stream: &mut TcpStream) -> Option<Request> {
    let mut reader = BufReader::new(stream.try_clone().ok()?);
    let mut line = String::new();
    reader.read_line(&mut line).ok()?;
    let mut parts = line.split_whitespace();
    let (method, path) = (parts.next()?.to_string(), parts.next()?.to_string());
    let mut headers = Vec::new();
    loop {
        line.clear();
        if reader.read_line(&mut line).ok()? == 0 {
            return None;
        }
        let text = line.trim_end();
        if text.is_empty() {
            break;
        }
        if let Some((name, value)) = text.split_once(':') {
            headers.push((name.trim().to_ascii_lowercase(), value.trim().to_string()));
        }
    }
    let find = |name: &str| headers.iter().find(|(key, _)| key == name).map(|(_, value)| value.clone());
    let mut body = Vec::new();
    if find("transfer-encoding").is_some_and(|value| value.to_ascii_lowercase().contains("chunked")) {
        loop {
            line.clear();
            reader.read_line(&mut line).ok()?;
            let size = usize::from_str_radix(line.trim().split(';').next()?, 16).ok()?;
            if size == 0 {
                let _ = reader.read_line(&mut line);
                break;
            }
            let mut chunk = vec![0; size];
            reader.read_exact(&mut chunk).ok()?;
            body.extend_from_slice(&chunk);
            let mut crlf = [0u8; 2];
            reader.read_exact(&mut crlf).ok()?;
        }
    } else if let Some(length) = find("content-length").and_then(|value| value.parse::<usize>().ok()) {
        body.resize(length, 0);
        reader.read_exact(&mut body).ok()?;
    }
    Some(Request { method, path, headers, body })
}

fn respond(stream: &mut TcpStream, status: u16, body: &Value) {
    let text = body.to_string();
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        429 => "Too Many Requests",
        502 => "Bad Gateway",
        _ => "Error",
    };
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
        text.len()
    );
    let _ = stream.write_all(head.as_bytes()).and_then(|()| stream.write_all(text.as_bytes()));
}

/// An error in Anthropic's shape, which Claude Code shows as it is.
fn anthropic_error(status: u16, message: &str) -> Value {
    serde_json::to_value(errors_map::status_to_anthropic_error(status, message, None)).unwrap_or_else(|_| json!({"type": "error"}))
}

fn serve(mut stream: TcpStream, token: &str) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(120)));
    let Some(request) = read_request(&mut stream) else {
        return;
    };
    let given = request.header("x-api-key").or_else(|| request.header("authorization").map(|value| value.trim_start_matches("Bearer ").trim()));
    if given != Some(token) {
        respond(&mut stream, 401, &anthropic_error(401, "This address answers only Pult's sessions."));
        return;
    }
    let path = request.path.split('?').next().unwrap_or("");
    match (request.method.as_str(), path) {
        ("POST", "/v1/messages/count_tokens") => {
            // An estimate: AWS has no way to count for another maker's model, and Claude Code only needs the size.
            respond(&mut stream, 200, &json!({"input_tokens": request.body.len() / 4}));
        }
        ("POST", "/v1/messages") => messages(&mut stream, &request.body),
        ("GET" | "HEAD", "/") => respond(&mut stream, 200, &json!({})),
        _ => respond(&mut stream, 404, &anthropic_error(404, "Not found")),
    }
    let _ = stream.shutdown(Shutdown::Both);
}

/// The request in OpenAI's format for AWS, and whether its answer is a stream.
pub fn translate(body: &[u8]) -> Result<(Value, bool, String), String> {
    let mut value: Value = serde_json::from_slice(body).map_err(|error| error.to_string())?;
    anyllm_translate::normalize_anthropic_request_json(&mut value, Some(32_000));
    let request: MessageCreateRequest = serde_json::from_value(value).map_err(|error| error.to_string())?;
    let model = request.model.trim_end_matches("[1m]").to_string();
    let stream = request.stream == Some(true);
    let mut openai = message_map::anthropic_to_openai_request(&request);
    openai.model = model;
    let value = serde_json::to_value(&openai).map_err(|error| error.to_string())?;
    Ok((value, stream, request.model))
}

fn messages(stream: &mut TcpStream, body: &[u8]) {
    let (openai, streaming, model) = match translate(body) {
        Ok(translated) => translated,
        Err(error) => {
            respond(stream, 400, &anthropic_error(400, &format!("Pult couldn't read the request: {error}")));
            return;
        }
    };
    let (key, region) = credentials();
    if key.is_empty() {
        respond(stream, 401, &anthropic_error(401, "Bedrock isn't connected in Pult: Settings → Models."));
        return;
    }
    let url = format!("https://bedrock-runtime.{region}.amazonaws.com/openai/v1/chat/completions");
    let agent: ureq::Agent = crate::http::builder().http_status_as_error(false).timeout_connect(Some(Duration::from_secs(15))).build().into();
    let response = agent.post(&url).header("Authorization", format!("Bearer {key}")).content_type("application/json").send(openai.to_string());
    let mut response = match response {
        Ok(response) => response,
        Err(error) => {
            respond(stream, 502, &anthropic_error(502, &format!("Pult couldn't reach AWS: {error}")));
            return;
        }
    };
    let status = response.status().as_u16();
    if status != 200 {
        let text = response.body_mut().read_to_string().unwrap_or_default();
        let message = serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|value| {
                value.pointer("/error/message").or_else(|| value.get("message")).or_else(|| value.get("Message")).and_then(Value::as_str).map(str::to_string)
            })
            .unwrap_or(text);
        respond(stream, status, &anthropic_error(status, &message));
        return;
    }
    if !streaming {
        let text = response.body_mut().read_to_string().unwrap_or_default();
        let mut value: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        if let Some(choices) = value.get_mut("choices").and_then(Value::as_array_mut) {
            for choice in choices {
                if let Some(content) = choice.pointer_mut("/message/content")
                    && let Some(text) = content.as_str()
                {
                    let mut reasoning = Reasoning::default();
                    let shown = reasoning.feed(text) + &reasoning.held;
                    *content = Value::String(shown.trim_start().to_string());
                }
            }
        }
        match serde_json::from_value::<ChatCompletionResponse>(value) {
            Ok(answer) => {
                let translated = message_map::openai_to_anthropic_response(&answer, &model);
                respond(stream, 200, &serde_json::to_value(translated).unwrap_or_default());
            }
            Err(error) => respond(stream, 502, &anthropic_error(502, &format!("AWS answered in an unexpected form: {error}"))),
        }
        return;
    }
    let head = "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncache-control: no-cache\r\nconnection: close\r\n\r\n";
    if stream.write_all(head.as_bytes()).is_err() {
        return;
    }
    let mut translator = anyllm_translate::new_stream_translator(model);
    let mut chunks = Chunks::default();
    let reader = BufReader::new(response.into_body().into_reader());
    for line in reader.lines() {
        let Ok(line) = line else { break };
        let Some(data) = line.strip_prefix("data:").map(str::trim) else {
            continue;
        };
        if data == "[DONE]" {
            break;
        }
        let Ok(value) = serde_json::from_str::<Value>(data) else {
            continue;
        };
        for chunk in chunks.take(value) {
            if !send_events(stream, translator.process_chunk(&chunk)) {
                return;
            }
        }
    }
    for chunk in chunks.finish() {
        send_events(stream, translator.process_chunk(&chunk));
    }
    send_events(stream, translator.finish());
}

/// AWS's chunks made fit for the translator.
///
/// Two of AWS's habits break the translated stream: a chunk with an empty text (`"content": ""`) — the first one, and
/// the one that ends a tool call — makes the translator open a text block under the number of the tool call still open,
/// which Claude Code refuses as a malformed stream; and the token count comes in a chunk of its own after the one that
/// ends the answer, which the translator drops as trailing. So empty texts are removed, and the ending chunk waits for
/// the count. Some models (MiniMax) also put their reasoning into the text between `<reasoning>` tags: it is cut out,
/// as the translator would drop reasoning anyway, so it doesn't land in the conversation.
#[derive(Default)]
struct Chunks {
    ending: Option<Value>,
    reasoning: Reasoning,
}

/// Cuts `<reasoning>…</reasoning>` out of a text that comes in pieces; a tag may be split between two pieces.
#[derive(Default)]
struct Reasoning {
    inside: bool,
    /// The end of the last piece that may be the start of a tag.
    held: String,
}

impl Reasoning {
    const OPEN: &'static str = "<reasoning>";
    const CLOSE: &'static str = "</reasoning>";

    fn feed(&mut self, piece: &str) -> String {
        let mut text = std::mem::take(&mut self.held) + piece;
        let mut out = String::new();
        loop {
            let tag = if self.inside { Self::CLOSE } else { Self::OPEN };
            if let Some(at) = text.find(tag) {
                if !self.inside {
                    out.push_str(&text[..at]);
                }
                text = text[at + tag.len()..].to_string();
                self.inside = !self.inside;
                continue;
            }
            // Hold back an ending that could grow into the tag.
            let keep = (1..tag.len()).rev().find(|n| text.len() >= *n && text.is_char_boundary(text.len() - n) && tag.starts_with(&text[text.len() - n..])).unwrap_or(0);
            let split = text.len() - keep;
            if !self.inside {
                out.push_str(&text[..split]);
            }
            self.held = text[split..].to_string();
            return out;
        }
    }
}

impl Chunks {
    fn take(&mut self, mut value: Value) -> Vec<ChatCompletionChunk> {
        if let Some(choices) = value.get_mut("choices").and_then(Value::as_array_mut) {
            for choice in choices.iter_mut() {
                if let Some(delta) = choice.get_mut("delta").and_then(Value::as_object_mut)
                    && let Some(content) = delta.get("content").and_then(Value::as_str)
                {
                    let shown = self.reasoning.feed(content);
                    if shown.is_empty() {
                        delta.remove("content");
                    } else {
                        delta.insert("content".into(), Value::String(shown));
                    }
                }
            }
        }
        let mut out = Vec::new();
        let usage = value.get("usage").filter(|usage| !usage.is_null()).cloned();
        let ends = value.get("choices").and_then(Value::as_array).is_some_and(|choices| {
            choices.iter().any(|choice| choice.get("finish_reason").is_some_and(|reason| !reason.is_null()))
        });
        if let Some(mut ending) = self.ending.take() {
            if let Some(usage) = usage.clone() {
                ending["usage"] = usage;
                out.extend(serde_json::from_value(ending).ok());
                return out;
            }
            out.extend(serde_json::from_value(ending).ok());
        }
        if ends && usage.is_none() {
            self.ending = Some(value);
        } else {
            out.extend(serde_json::from_value(value).ok());
        }
        out
    }

    fn finish(&mut self) -> Vec<ChatCompletionChunk> {
        self.ending.take().and_then(|ending| serde_json::from_value(ending).ok()).into_iter().collect()
    }
}

/// The company's key and region, read at every request. `PULT_BEDROCK_KEY` / `PULT_BEDROCK_REGION` stand in for them in
/// the live test, which must not touch the owner's settings.
fn credentials() -> (String, String) {
    let config = crate::models::load(&crate::sync::Paths::real());
    let key = std::env::var("PULT_BEDROCK_KEY").ok().filter(|key| !key.is_empty()).unwrap_or(config.bedrock.key);
    let region = std::env::var("PULT_BEDROCK_REGION").ok().filter(|region| !region.is_empty()).unwrap_or(config.bedrock.region);
    (key.trim().to_string(), region.trim().to_string())
}

/// Server-sent events in Anthropic's form: `event: <type>` and its data. `false` — the session went away.
fn send_events(stream: &mut TcpStream, events: Vec<anyllm_translate::anthropic::StreamEvent>) -> bool {
    let mut text = String::new();
    for event in events {
        let Ok(value) = serde_json::to_value(&event) else { continue };
        let kind = value.get("type").and_then(Value::as_str).unwrap_or("message").to_string();
        text.push_str(&format!("event: {kind}\ndata: {value}\n\n"));
    }
    text.is_empty() || (stream.write_all(text.as_bytes()).is_ok() && stream.flush().is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_claude_code_request_becomes_an_openai_one() {
        let body = json!({
            "model": "qwen.qwen3-coder-30b-a3b-v1:0",
            "max_tokens": 1000,
            "stream": true,
            "system": [{"type": "text", "text": "You are Claude Code.", "cache_control": {"type": "ephemeral"}}],
            "tools": [{"name": "Read", "description": "Read a file", "input_schema": {"type": "object", "properties": {"file_path": {"type": "string"}}, "required": ["file_path"]}}],
            "messages": [
                {"role": "user", "content": [{"type": "text", "text": "Read /tmp/a.txt"}]},
                {"role": "assistant", "content": [{"type": "tool_use", "id": "toolu_1", "name": "Read", "input": {"file_path": "/tmp/a.txt"}}]},
                {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "toolu_1", "content": "hello"}]}
            ],
            "metadata": {"user_id": "x"}
        });
        let (openai, streaming, model) = translate(body.to_string().as_bytes()).unwrap();
        assert!(streaming);
        assert_eq!(model, "qwen.qwen3-coder-30b-a3b-v1:0");
        assert_eq!(openai["model"], "qwen.qwen3-coder-30b-a3b-v1:0");
        assert_eq!(openai["tools"][0]["function"]["name"], "Read");
        let roles: Vec<&str> = openai["messages"].as_array().unwrap().iter().map(|m| m["role"].as_str().unwrap()).collect();
        assert!(roles.contains(&"tool"), "the tool result is a tool message: {roles:?}");
        assert_eq!(openai["stream_options"]["include_usage"], true);
    }

    /// A real Claude Code session through the address: `PULT_BEDROCK_KEY=<key> cargo test live_claude_code_through_the_route
    /// -- --ignored --nocapture`. One short turn on Qwen3-Coder with a tool call — a few hundred tokens of the company's.
    #[test]
    #[ignore]
    fn live_claude_code_through_the_route() {
        assert!(std::env::var("PULT_BEDROCK_KEY").is_ok(), "PULT_BEDROCK_KEY");
        let route = ensure().unwrap();
        let dir = std::env::temp_dir().join(format!("pult-route-live-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("config")).unwrap();
        std::fs::write(dir.join("secret.txt"), "the word is PELICAN\n").unwrap();
        let model = std::env::var("PULT_BEDROCK_MODEL").unwrap_or_else(|_| "qwen.qwen3-coder-30b-a3b-v1:0".into());
        let settings = json!({"env": {
            "ANTHROPIC_BASE_URL": route.base_url(), "ANTHROPIC_AUTH_TOKEN": route.token, "CLAUDE_CODE_USE_BEDROCK": "0",
            "ANTHROPIC_MODEL": model, "ANTHROPIC_DEFAULT_OPUS_MODEL": model, "ANTHROPIC_DEFAULT_SONNET_MODEL": model,
            "ANTHROPIC_DEFAULT_HAIKU_MODEL": model, "CLAUDE_CODE_SUBAGENT_MODEL": model,
            "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC": "1", "DISABLE_TELEMETRY": "1"}});
        let claude = dirs::home_dir().unwrap().join(".local/bin/claude");
        let output = std::process::Command::new(claude)
            .args(["-p", "Read the file secret.txt in the current folder with the Read tool and reply with the word it names, nothing else.",
                   "--settings", &settings.to_string(), "--allowedTools", "Read", "--output-format", "json", "--no-session-persistence"])
            .current_dir(&dir)
            .env("CLAUDE_CONFIG_DIR", dir.join("config"))
            .envs(std::env::vars().filter(|(name, _)| !name.starts_with("CLAUDE") && !name.starts_with("ANTHROPIC")))
            .env_clear()
            .envs(std::env::vars().filter(|(name, _)| !name.starts_with("CLAUDE") && !name.starts_with("ANTHROPIC")))
            .env("CLAUDE_CONFIG_DIR", dir.join("config"))
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&output.stdout);
        if let Ok(value) = serde_json::from_str::<Value>(&text) {
            println!("result: {:?}\nturns: {:?}\nerror: {:?}", value.get("result"), value.get("num_turns"), value.get("is_error"));
        }
        println!("stderr: {}", String::from_utf8_lossy(&output.stderr));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(text.to_uppercase().contains("PELICAN"), "the answer names the word");
    }

    /// AWS's stream of a tool call, as it came on 20.12.2026 (the `obfuscation` padding left out).
    #[test]
    fn a_tool_call_stream_translates_into_a_well_formed_one() {
        let lines = [
            r#"{"choices":[{"delta":{"content":"","role":"assistant"},"finish_reason":null,"index":0}],"id":"c1","model":"qwen","object":"chat.completion.chunk"}"#,
            r#"{"choices":[{"delta":{"content":"I'll read it."},"finish_reason":null,"index":0}],"id":"c1","model":"qwen","object":"chat.completion.chunk"}"#,
            r#"{"choices":[{"delta":{"tool_calls":[{"function":{"arguments":"{","name":"Read"},"id":"call_1","index":0,"type":"function"}]},"finish_reason":null,"index":0}],"id":"c1","model":"qwen","object":"chat.completion.chunk"}"#,
            r#"{"choices":[{"delta":{"tool_calls":[{"function":{"arguments":"\"file_path\": \"/tmp/a.txt\""},"index":0,"type":"function"}]},"finish_reason":null,"index":0}],"id":"c1","model":"qwen","object":"chat.completion.chunk"}"#,
            r#"{"choices":[{"delta":{"tool_calls":[{"function":{"arguments":"}"},"index":0,"type":"function"}]},"finish_reason":null,"index":0}],"id":"c1","model":"qwen","object":"chat.completion.chunk"}"#,
            r#"{"choices":[{"delta":{"content":""},"finish_reason":"tool_calls","index":0}],"id":"c1","model":"qwen","object":"chat.completion.chunk"}"#,
            r#"{"choices":[],"id":"c1","model":"qwen","object":"chat.completion.chunk","usage":{"prompt_tokens":120,"completion_tokens":30,"total_tokens":150}}"#,
        ];
        let mut translator = anyllm_translate::new_stream_translator("qwen".into());
        let mut chunks = Chunks::default();
        let mut events = Vec::new();
        for line in lines {
            for chunk in chunks.take(serde_json::from_str(line).unwrap()) {
                events.extend(translator.process_chunk(&chunk));
            }
        }
        for chunk in chunks.finish() {
            events.extend(translator.process_chunk(&chunk));
        }
        events.extend(translator.finish());
        let events: Vec<Value> = events.iter().map(|event| serde_json::to_value(event).unwrap()).collect();
        // Every block starts once and stops once, in order; none starts while another is open.
        let mut open: Option<u64> = None;
        let mut seen = Vec::new();
        for event in &events {
            match event["type"].as_str().unwrap() {
                "content_block_start" => {
                    let index = event["index"].as_u64().unwrap();
                    assert!(open.is_none() && !seen.contains(&index), "block {index} starts while {open:?} is open: {events:#?}");
                    open = Some(index);
                    seen.push(index);
                }
                "content_block_stop" => {
                    assert_eq!(open.take(), event["index"].as_u64(), "{events:#?}");
                }
                _ => {}
            }
        }
        let kinds: Vec<&str> = events.iter().filter(|e| e["type"] == "content_block_start").map(|e| e["content_block"]["type"].as_str().unwrap()).collect();
        assert_eq!(kinds, ["text", "tool_use"]);
        let delta = events.iter().find(|e| e["type"] == "message_delta").unwrap();
        assert_eq!(delta["delta"]["stop_reason"], "tool_use");
        assert_eq!(delta["usage"]["output_tokens"], 30, "the token count isn't lost");
    }

    #[test]
    fn reasoning_in_the_text_is_cut_out_even_split_between_pieces() {
        let mut reasoning = Reasoning::default();
        let pieces = ["<reas", "oning>The user asks", " for a word.</reaso", "ning>\n\nPELI", "CAN <b>ok</b>"];
        let shown: String = pieces.iter().map(|piece| reasoning.feed(piece)).collect();
        assert_eq!(shown, "\n\nPELICAN <b>ok</b>");
    }

    #[test]
    fn the_address_answers_only_its_token() {
        let route = ensure().unwrap();
        let ask = |token: &str| {
            let mut stream = TcpStream::connect(("127.0.0.1", route.port)).unwrap();
            let body = "{}";
            write!(stream, "POST /v1/messages/count_tokens HTTP/1.1\r\nhost: x\r\nx-api-key: {token}\r\ncontent-length: {}\r\n\r\n{body}", body.len()).unwrap();
            let mut answer = String::new();
            stream.read_to_string(&mut answer).unwrap();
            answer
        };
        assert!(ask("wrong").starts_with("HTTP/1.1 401"));
        let answer = ask(&route.token);
        assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
        assert!(answer.contains("input_tokens"));
    }
}
