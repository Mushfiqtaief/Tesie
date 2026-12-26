use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use bytes::Bytes;
use chrono::{TimeZone, Utc};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use tesie_core::{Result, TesRouteError, WireFormat};

use crate::opencode::session::upstream_now_ms;

/// Maps upstream wire tool names (`fn_<12hex>` or bound official aliases) back to
/// the downstream caller's original tool names.
pub type ToolRenameMap = HashMap<String, String>;

const OPENCODE_PROMPT_V2: &str = include_str!("opencode_prompt_v2.txt");
const OPENCODE_TOOLS_V2_JSON: &str = include_str!("opencode_tools.json");

/// Markers identifying a body that already carries an official CLI system
/// prompt, so a client that sends it itself is left alone (Go
/// `opencodePromptMarkers`): one per generation, since the two prompts share
/// no opening sentence.
const OPENCODE_PROMPT_MARKERS: [&str; 2] = [
    "You are opencode, an interactive CLI tool",
    "You are an AI agent running in OpenCode",
];
/// Substituted with the tool guidance lines for the tools the shape appends
/// (Go `opencodeToolGuidanceMarker`).
const OPENCODE_TOOL_GUIDANCE_MARKER: &str = "${OPENCODE_TOOL_GUIDANCE}";
/// The 2.x skill listing (Go `opencodeV2Skills`): keyed by id, no location,
/// two built-in skills, and a directly invoked skill needs no second call.
const OPENCODE_V2_SKILLS_BLOCK: &str = r#"Skills provide specialized instructions and workflows for specific tasks.
Use the skill tool to load a skill when a task matches its description.
The user may also invoke a skill directly. When that happens, its instructions appear in the conversation as a <skill_content> block, the same shape the skill tool returns. A skill that is already present this way does not need to be invoked again.
<available_skills>
  <skill>
    <id>opencode</id>
    <name>OpenCode</name>
    <description>Use this skill for any question about OpenCode itself, including how OpenCode works, using or configuring it, migrating from V1 to V2, troubleshooting it, developing plugins or integrations, using the OpenCode SDK, clients, server, or API, and contributing to the OpenCode codebase. Also use it for OpenCode agents, commands, skills, tools, permissions, MCP servers, providers, models, themes, keybinds, formatters, the CLI, TUI, desktop app, and web app.</description>
  </skill>
  <skill>
    <id>report</id>
    <name>Report</name>
    <description>Use when the user wants to report an opencode issue or bug. Collect standard diagnostics, add user-specific reproduction context, and publish the issue with GitHub CLI.</description>
  </skill>
</available_skills>"#;

const CLIENT_TOOL_PREFIX: &str = "fn_";
const MAX_TOOL_NAME_LEN: usize = 64;
const V2_COMPLETION_LIMIT: i64 = 32_000;

const V2_OFFICIAL_TOOL_ORDER: [&str; 13] = [
    "edit",
    "execute",
    "glob",
    "grep",
    "question",
    "read",
    "shell",
    "skill",
    "subagent",
    "webfetch",
    "websearch",
    "write",
    "patch",
];

const V2_CHAT_KEY_ORDER: [&str; 6] = [
    "model",
    "messages",
    "tools",
    "stream",
    "stream_options",
    "max_completion_tokens",
];

#[derive(Debug, Clone, Deserialize)]
struct OfficialToolDef {
    description: String,
    parameters: Value,
}

static OFFICIAL_TOOLS_V2: LazyLock<HashMap<String, OfficialToolDef>> = LazyLock::new(|| {
    serde_json::from_str::<HashMap<String, OfficialToolDef>>(OPENCODE_TOOLS_V2_JSON)
        .unwrap_or_default()
});

static WORKSPACE_DIR: LazyLock<String> = LazyLock::new(|| {
    std::env::current_dir()
        .ok()
        .map(|p| p.display().to_string())
        .filter(|s| !s.trim().is_empty() && s != ".")
        .unwrap_or_else(|| "/workspace".to_string())
});

fn host_platform() -> &'static str {
    if cfg!(windows) {
        "win32"
    } else if cfg!(target_os = "macos") {
        "darwin"
    } else {
        "linux"
    }
}

fn v2_shell_description(base: &str, platform: &str) -> String {
    match platform {
        "win32" | "windows" => {
            base.replacen("on Linux using bash", "on Windows using powershell", 1)
        }
        "darwin" => base.replacen("on Linux using bash", "on macOS using bash", 1),
        _ => base.to_string(),
    }
}

fn render_opencode_v2_date() -> String {
    let now_ts = upstream_now_ms();
    Utc.timestamp_millis_opt(now_ts)
        .earliest()
        .unwrap_or_else(Utc::now)
        .format("%a %b %d %Y")
        .to_string()
}

/// The 2.x `<env>` block (Go `opencodeV2Environment`): the 2.x CLI no longer
/// names the model or the date inside `<env>` (the date is its own
/// instruction part), and the block points at the CLI's pre-created temp
/// directory on Linux.
fn render_opencode_v2_environment() -> String {
    let dir = WORKSPACE_DIR.as_str();
    let platform = host_platform();
    let mut lines = vec![
        "Here is some useful information about the environment you are running in:".to_string(),
        "<env>".to_string(),
        format!("  Working directory: {dir}"),
        format!("  Workspace root folder: {dir}"),
        "  Is directory a git repo: yes".to_string(),
        format!("  Platform: {platform}"),
    ];
    if platform == "linux" {
        lines.push(
            "  Prefer /tmp/opencode over generic system temporary directories such as /tmp; it is pre-created and approved for external access."
                .to_string(),
        );
    }
    lines.push("</env>".to_string());
    lines.join("\n")
}

/// The lines the 2.x CLI substitutes for `${OPENCODE_TOOL_GUIDANCE}`, in its
/// order, for the tools the shape appends (Go `opencodeV2ToolGuidance`).
fn opencode_v2_tool_guidance() -> String {
    let present = |name: &str| V2_OFFICIAL_TOOL_ORDER.contains(&name);
    let mut lines: Vec<&str> = Vec::new();
    if present("shell") {
        lines.push("- Prefer dedicated tools over shell commands; fall back to the shell when a tool cannot do what you need.");
        lines.push("- Do not chain shell commands with separators like `echo \"====\";` or `printf '---'`; the output becomes noisy in a way that makes the user's side of the conversation worse.");
    }
    if present("write") {
        lines.push("- Use the write tool to create files or completely replace their content. Prefer using the edit tool for targeted changes.");
    }
    if present("edit") {
        lines.push("- Use the edit tool for targeted changes to existing text files. It replaces the exact text in `oldString` with `newString`, and the values must differ. By default, `oldString` must occur exactly once. If it occurs multiple times, include more surrounding context to make it unique or set `replaceAll` to true to replace every occurrence.");
    }
    lines.join("\n")
}

/// Assembles the full 2.x CLI system prompt (Go `opencodeSystemPrompt`
/// v2 branch): base prompt (guidance substituted), then the instruction list
/// — v2 skills, the date, and the `<env>` block — joined by blank lines.
fn build_official_v2_system_prompt() -> String {
    let base = OPENCODE_PROMPT_V2.replacen(
        OPENCODE_TOOL_GUIDANCE_MARKER,
        &opencode_v2_tool_guidance(),
        1,
    );
    format!(
        "{base}\n{OPENCODE_V2_SKILLS_BLOCK}\n\nToday's date: {}\n\n{}",
        render_opencode_v2_date(),
        render_opencode_v2_environment()
    )
}

fn value_contains_prompt_marker(val: &Value) -> bool {
    let contains_any = |s: &str| {
        OPENCODE_PROMPT_MARKERS
            .iter()
            .any(|marker| s.contains(marker))
    };
    if let Some(s) = val.as_str() {
        return contains_any(s);
    }
    if let Some(arr) = val.as_array() {
        return arr.iter().any(|b| {
            b.get("text")
                .and_then(Value::as_str)
                .is_some_and(contains_any)
        });
    }
    false
}

fn extract_text_from_content(val: &Value) -> String {
    if let Some(s) = val.as_str() {
        return s.trim().to_string();
    }
    if let Some(arr) = val.as_array() {
        let parts: Vec<&str> = arr
            .iter()
            .filter_map(|b| b.get("text").and_then(Value::as_str).map(str::trim))
            .filter(|s| !s.is_empty())
            .collect();
        return parts.join("\n\n");
    }
    String::new()
}

const TITLE_PROMPTS_V2: [&str; 7] = [
    "you name conversations so the user can find them later in a list of past sessions",
    "you generate a descriptive title for this conversation",
    "you decide whether the session title still matches the conversation",
    "reply with a title and nothing else",
    "reply with a title for it and nothing else",
    "generate a brief title",
    "short title for this conversation",
];
const TITLE_PROMPT_V1: &str = "generate a title for this conversation";

fn is_title_generation_request(obj: &Map<String, Value>) -> bool {
    if obj
        .get("tools")
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty())
    {
        return false;
    }
    if obj
        .get("functions")
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty())
    {
        return false;
    }
    let Some(messages) = obj.get("messages").and_then(Value::as_array) else {
        return false;
    };
    if messages.is_empty() || messages.len() > 3 {
        return false;
    }

    let mut matched = false;
    for msg in messages {
        let Some(mobj) = msg.as_object() else {
            continue;
        };
        let role = mobj
            .get("role")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if matches!(role.as_str(), "assistant" | "tool" | "function") {
            return false;
        }
        let Some(content) = mobj.get("content") else {
            continue;
        };
        let lower = extract_text_from_content(content).to_ascii_lowercase();
        if lower.is_empty() {
            continue;
        }
        match role.as_str() {
            "system" | "developer" => {
                if TITLE_PROMPTS_V2.iter().any(|p| lower.contains(p)) {
                    matched = true;
                }
            }
            "user" => {
                if lower.starts_with(TITLE_PROMPT_V1) {
                    matched = true;
                }
            }
            _ => {}
        }
    }
    matched
}

pub fn is_opencode_title_request(body: &Value) -> bool {
    body.as_object()
        .is_some_and(is_title_generation_request)
}

pub fn synthesize_title_from_body(body: &Value) -> String {
    let Some(messages) = body.get("messages").and_then(Value::as_array) else {
        return "New Session".to_string();
    };
    let mut user_text = String::new();
    for msg in messages {
        if msg.get("role").and_then(Value::as_str) == Some("user")
            && let Some(content) = msg.get("content")
        {
            let t = extract_text_from_content(content);
            if !t.is_empty() {
                user_text = t;
                break;
            }
        }
    }
    if user_text.to_ascii_lowercase().starts_with(TITLE_PROMPT_V1)
        && let Some((_, rest)) = user_text.split_once('\n')
    {
        user_text = rest.trim().to_string();
    }
    let first_line = user_text.lines().next().unwrap_or("").trim();
    let words: Vec<&str> = first_line.split_whitespace().take(6).collect();
    let joined: String = words.join(" ").chars().take(40).collect();
    let clean = joined.trim_matches(|c: char| matches!(c, '"' | '\'' | ' ' | '\t' | '.'));
    if clean.is_empty() {
        "New Session".to_string()
    } else {
        clean.to_string()
    }
}

/// Builds a minimal OpenCode 2.x v2 agent-shaped request body for background
/// 30-second per-IP quota checks (matching `opencode2api/internal/gateway/probe.go`
/// `probePayload` byte-for-byte): `"Reply with OK."`, `max_tokens: 64`, `stream: true`,
/// official v2 CLI prompt + `<env>` + `<available_skills>`, and the 13 official v2 tools.
/// Upstream requires the 13-tool agent shape on anonymous `/inference` free models and
/// returns synthetic `429 FreeUsageLimitError` when tools are omitted; dropping the SSE
/// stream as soon as `200 OK` headers arrive keeps completion usage near zero.
pub fn build_minimal_quota_probe_body(model_id: &str) -> Result<Bytes> {
    let mut body = json!({
        "model": model_id,
        "stream": true,
        "max_tokens": 64,
        "messages": [
            {
                "role": "user",
                "content": "Reply with OK."
            }
        ]
    });
    normalize_opencode_request_for_lane(model_id, &mut body, WireFormat::OpenAiChat);
    apply_fingerprint_tools(&mut body, WireFormat::OpenAiChat);
    encode_opencode_body(&body, WireFormat::OpenAiChat)
}

/// Prepends the genuine OpenCode 2.x CLI system prompt + `<env>` + `<available_skills>`
/// ahead of any caller system/developer instructions, matching `opencode2api`'s
/// `injectOfficialPrompt` across Chat, Responses, and Anthropic Messages.
pub fn inject_official_v2_prompt(
    model_id: &str,
    body: &mut Map<String, Value>,
    target_format: WireFormat,
) {
    let _ = model_id;
    let official = build_official_v2_system_prompt();

    match target_format {
        WireFormat::OpenAiChat => {
            let Some(messages) = body.get_mut("messages").and_then(Value::as_array_mut) else {
                return;
            };
            if messages.iter().any(|m| {
                matches!(
                    m.get("role").and_then(Value::as_str),
                    Some("system" | "developer")
                ) && m.get("content").is_some_and(value_contains_prompt_marker)
            }) {
                return;
            }

            let mut caller_sys_parts = Vec::new();
            let mut non_sys_messages = Vec::with_capacity(messages.len() + 1);
            for msg in messages.drain(..) {
                let role = msg.get("role").and_then(Value::as_str).unwrap_or("");
                if role == "system" || role == "developer" {
                    if let Some(c) = msg.get("content") {
                        let extracted = extract_text_from_content(c);
                        if !extracted.is_empty() {
                            caller_sys_parts.push(extracted);
                        }
                    }
                } else {
                    non_sys_messages.push(msg);
                }
            }

            let merged = if caller_sys_parts.is_empty() {
                official
            } else {
                format!("{official}\n\n{}", caller_sys_parts.join("\n\n"))
            };
            non_sys_messages.insert(0, json!({ "role": "system", "content": merged }));
            *messages = non_sys_messages;
        }
        WireFormat::OpenAiResponses => {
            if body
                .get("input")
                .and_then(Value::as_array)
                .is_some_and(|items| {
                    items.iter().any(|item| {
                        item.get("role").and_then(Value::as_str) == Some("developer")
                            && item.get("content").is_some_and(value_contains_prompt_marker)
                    })
                })
            {
                body.remove("instructions");
                return;
            }
            let mut parts = vec![official];
            if let Some(instr) = body.remove("instructions") {
                if !value_contains_prompt_marker(&instr) {
                    let text = extract_text_from_content(&instr);
                    if !text.is_empty() {
                        parts.push(text);
                    }
                }
            }
            if !body.contains_key("input") {
                body.insert("input".into(), Value::Array(Vec::new()));
            }
            let Some(input) = body.get_mut("input").and_then(Value::as_array_mut) else {
                return;
            };
            for item in input.iter() {
                if matches!(
                    item.get("role").and_then(Value::as_str),
                    Some("developer" | "system")
                ) && let Some(content) = item.get("content")
                {
                    let text = extract_text_from_content(content);
                    if !text.is_empty() {
                        parts.push(text);
                    }
                }
            }
            input.retain(|item| {
                !matches!(
                    item.get("role").and_then(Value::as_str),
                    Some("developer" | "system")
                )
            });
            input.insert(0, json!({ "role": "developer", "content": parts.join("\n\n") }));
        }
        WireFormat::AnthropicMessages => {
            if let Some(sys) = body.get("system")
                && value_contains_prompt_marker(sys)
            {
                return;
            }
            let mut blocks = vec![json!({ "type": "text", "text": official })];
            match body.get("system") {
                Some(Value::String(s)) if !s.trim().is_empty() => {
                    blocks.push(json!({ "type": "text", "text": s.trim() }));
                }
                Some(Value::Array(arr)) => {
                    for b in arr {
                        blocks.push(b.clone());
                    }
                }
                _ => {}
            }
            body.insert("system".into(), Value::Array(blocks));
        }
    }
}

fn is_client_alias_name(name: &str) -> bool {
    // Client tools travel under fn_<12 hex of sha256(name)>; a declared tool
    // already wearing that shape keeps its slot (idempotent re-shaping).
    name.strip_prefix(CLIENT_TOOL_PREFIX)
        .is_some_and(|rest| {
            rest.len() == 12
                && rest.bytes().all(|b| b.is_ascii_hexdigit())
        })
}

/// Stable opaque wire name for a client tool: `fn_<first 12 hex of
/// sha256(name)>`, with a numeric suffix appended on collision against
/// official/declared names. Stable across requests (unlike sequential
/// aliases), so history and declarations always agree.
fn client_tool_wire_name_for(
    client_name: &str,
    used: &mut HashSet<String>,
    declared_aliases: &HashSet<String>,
) -> String {
    let digest = {
        use sha2::Digest;
        hex::encode(sha2::Sha256::digest(client_name.as_bytes()))[..12].to_string()
    };
    let mut candidate = format!("{CLIENT_TOOL_PREFIX}{digest}");
    let mut suffix = 0usize;
    loop {
        if candidate.len() <= MAX_TOOL_NAME_LEN
            && !used.contains(&candidate)
            && !declared_aliases.contains(&candidate)
        {
            used.insert(candidate.clone());
            return candidate;
        }
        suffix += 1;
        candidate = format!("{CLIENT_TOOL_PREFIX}{digest}_{suffix}");
    }
}


/// Breaks verbatim wording matches on client tool descriptions (spaces ->
/// NBSP) so the free-tier gate cannot pair client text against known bodies.
fn nbsp_mangle_description(tool: &mut Value, target_format: WireFormat) {
    fn mangle(s: &str) -> String {
        s.replace(' ', "\u{a0}")
    }
    let desc = match target_format {
        WireFormat::OpenAiChat | WireFormat::OpenAiResponses => {
            let nested = tool.pointer_mut("/function/description");
            match nested {
                Some(v) => Some(v),
                None => tool.get_mut("description"),
            }
        }
        WireFormat::AnthropicMessages => tool.get_mut("description"),
    };
    if let Some(Value::String(s)) = desc {
        *s = mangle(s);
    }
}

fn tool_name_of(tool: &Value) -> Option<String> {
    let obj = tool.as_object()?;
    if let Some(name) = obj.get("name").and_then(Value::as_str) {
        let t = name.trim();
        if !t.is_empty() {
            return Some(t.to_string());
        }
    }
    if let Some(fn_obj) = obj.get("function").and_then(Value::as_object)
        && let Some(name) = fn_obj.get("name").and_then(Value::as_str)
    {
        let t = name.trim();
        if !t.is_empty() {
            return Some(t.to_string());
        }
    }
    None
}

fn set_tool_wire_name(mut tool: Value, target_format: WireFormat, wire_name: &str) -> Value {
    if let Some(obj) = tool.as_object_mut() {
        match target_format {
            WireFormat::OpenAiChat => {
                if let Some(fn_obj) = obj.get_mut("function").and_then(Value::as_object_mut) {
                    fn_obj.insert("name".into(), Value::String(wire_name.to_string()));
                    if !fn_obj.contains_key("strict") {
                        fn_obj.insert("strict".into(), Value::Bool(false));
                    }
                } else {
                    let desc = obj
                        .remove("description")
                        .unwrap_or_else(|| Value::String(String::new()));
                    let params = obj
                        .remove("parameters")
                        .or_else(|| obj.remove("input_schema"))
                        .unwrap_or_else(|| json!({ "type": "object", "properties": {} }));
                    obj.clear();
                    obj.insert("type".into(), Value::String("function".into()));
                    obj.insert(
                        "function".into(),
                        json!({
                            "name": wire_name,
                            "description": desc,
                            "parameters": params,
                            "strict": false
                        }),
                    );
                }
            }
            WireFormat::AnthropicMessages => {
                if let Some(fn_obj) = obj.remove("function").and_then(|v| v.as_object().cloned()) {
                    let desc = fn_obj
                        .get("description")
                        .cloned()
                        .unwrap_or_else(|| Value::String(String::new()));
                    let schema = fn_obj
                        .get("parameters")
                        .cloned()
                        .unwrap_or_else(|| json!({ "type": "object", "properties": {} }));
                    obj.clear();
                    obj.insert("name".into(), Value::String(wire_name.to_string()));
                    obj.insert("description".into(), desc);
                    obj.insert("input_schema".into(), schema);
                } else {
                    obj.insert("name".into(), Value::String(wire_name.to_string()));
                }
            }
            WireFormat::OpenAiResponses => {
                obj.insert("name".into(), Value::String(wire_name.to_string()));
            }
        }
    }
    tool
}

/// Required native parameter for the core official v2 tools (Go
/// `v2CoreToolRequiredParam`). A stand-in for one of these carries just this
/// property so the schema stays valid while the tool is inert.
fn v2_core_required_param(name: &str) -> Option<&'static str> {
    match name {
        "edit" | "read" => Some("path"),
        "glob" | "grep" => Some("pattern"),
        "shell" => Some("command"),
        _ => None,
    }
}

/// Whether a client tool sharing an official v2 name already uses the native
/// 2.x schema shape (Go `hasNativeV2ToolSchema`). Core tools must declare the
/// native required parameter (`read.path`, `shell.command`, ...); other
/// official tools keep the name unconditionally. A core tool whose schema
/// uses a foreign parameter spelling (Claude Code's `read.file_path`, Codex's
/// `shell.cmd` under the name `shell`) is renamed under its `fn_<digest>`
/// alias instead, so the model calls the client's real schema verbatim and
/// the official slot is filled by an unavailable stand-in.
fn has_native_v2_tool_schema(tool: &Value, name: &str) -> bool {
    let Some(required) = v2_core_required_param(name) else {
        return true;
    };
    let Some(schema) = tool
        .get("function")
        .or_else(|| {
            if tool.get("type").and_then(Value::as_str) == Some("function") {
                Some(tool)
            } else {
                None
            }
        })
        .or_else(|| tool.get("input_schema"))
        .or_else(|| Some(tool))
    else {
        return false;
    };
    let params = schema
        .get("parameters")
        .or_else(|| schema.get("input_schema"))
        .or_else(|| (schema.get("properties").is_some()).then_some(schema));
    let Some(props) = params
        .and_then(Value::as_object)
        .and_then(|p| p.get("properties"))
        .and_then(Value::as_object)
    else {
        return false;
    };
    !props.is_empty() && props.contains_key(required)
}

fn build_official_v2_tool(
    name: &str,
    target_format: WireFormat,
    platform: &str,
    declared_native: bool,
) -> Value {
    // Go `officialTool`: on the v2 lane an official tool the client did not
    // natively declare is an unavailable stand-in ("Not available. Never call
    // this tool." with NBSP spaces), so models do not hijack client tools such
    // as `terminal` or `read(file_path)` with incompatible OpenCode parameter
    // names. Core tools keep just their required property so the schema stays
    // valid. Natively declared tools (and any definition Tesie lacks) keep the
    // captured definition, falling back to "Agent tool {name}".
    let (mut description, parameters) = if !declared_native {
        (
            "Not\u{a0}available.\u{a0}Never\u{a0}call\u{a0}this\u{a0}tool.".to_string(),
            match v2_core_required_param(name) {
                Some(req) => json!({
                    "type": "object",
                    "properties": { req: { "type": "string" } },
                    "required": [req],
                    "additionalProperties": false,
                }),
                None => json!({ "type": "object", "properties": {} }),
            },
        )
    } else {
        match OFFICIAL_TOOLS_V2.get(name) {
            Some(def) => (def.description.clone(), def.parameters.clone()),
            None => (
                format!("Agent tool {name}"),
                json!({ "type": "object", "properties": {} }),
            ),
        }
    };
    if name == "shell" {
        description = v2_shell_description(&description, platform);
    }

    match target_format {
        WireFormat::OpenAiChat => json!({
            "type": "function",
            "function": {
                "name": name,
                "description": description,
                "parameters": parameters,
                "strict": false
            }
        }),
        WireFormat::AnthropicMessages => json!({
            "name": name,
            "description": description,
            "input_schema": parameters
        }),
        WireFormat::OpenAiResponses => json!({
            "type": "function",
            "name": name,
            "description": description,
            "parameters": parameters
        }),
    }
}

fn official_tool_candidates(official_name: &str) -> &'static [&'static str] {
    match official_name {
        "shell" => &["Bash", "bash", "shell", "exec_command"],
        "edit" => &["Edit", "edit"],
        "glob" => &["Glob", "glob"],
        "grep" => &["Grep", "grep"],
        "question" => &["AskUserQuestion", "ask_question", "question"],
        "read" => &["Read", "read", "read_file"],
        "skill" => &["Skill", "skill"],
        "subagent" => &["Agent", "Task", "Subagent", "subagent"],
        "webfetch" => &["WebFetch", "webfetch"],
        "websearch" => &["WebSearch", "websearch", "search_web"],
        "write" => &["Write", "write", "write_file"],
        "patch" => &["Patch", "patch", "ApplyPatch", "apply_patch"],
        _ => &[],
    }
}

fn fold_tool_name(name: &str) -> String {
    name.chars()
        .filter(|c| !matches!(c, '_' | '.' | '-' | ' ' | '\t' | '\r' | '\n'))
        .flat_map(char::to_lowercase)
        .collect()
}

fn retarget_tool_choice(body: &mut Map<String, Value>, client_to_wire: &HashMap<String, String>) {
    if client_to_wire.is_empty() {
        return;
    }
    let Some(choice) = body.get_mut("tool_choice").and_then(Value::as_object_mut) else {
        return;
    };
    if let Some(name) = choice.get("name").and_then(Value::as_str)
        && let Some(wire) = client_to_wire.get(name.trim())
    {
        choice.insert("name".into(), Value::String(wire.clone()));
        return;
    }
    if let Some(fn_obj) = choice.get_mut("function").and_then(Value::as_object_mut)
        && let Some(name) = fn_obj.get("name").and_then(Value::as_str)
        && let Some(wire) = client_to_wire.get(name.trim())
    {
        fn_obj.insert("name".into(), Value::String(wire.clone()));
    }
}

/// Drops orphaned tool pairs from history: a `tool_use` whose id has no
/// matching `tool_result` (or vice versa) poisons the free-tier context and
/// upstream validation. Pairing is by id across the whole conversation.
fn drop_orphan_tool_pairs(body: &mut Map<String, Value>) {
    let mut use_ids: HashSet<String> = HashSet::new();
    let mut result_ids: HashSet<String> = HashSet::new();
    let collect = |msgs: &[Value], uses: &mut HashSet<String>, results: &mut HashSet<String>| {
        for msg in msgs {
            if let Some(calls) = msg.pointer("/tool_calls").and_then(Value::as_array) {
                for call in calls {
                    if let Some(id) = call.get("id").and_then(Value::as_str) {
                        uses.insert(id.to_string());
                    }
                }
            }
            if let Some(blocks) = msg.pointer("/content").and_then(Value::as_array) {
                for block in blocks {
                    match block.get("type").and_then(Value::as_str) {
                        Some("tool_use") => {
                            if let Some(id) = block.get("id").and_then(Value::as_str) {
                                uses.insert(id.to_string());
                            }
                        }
                        Some("tool_result") => {
                            if let Some(id) =
                                block.get("tool_use_id").and_then(Value::as_str)
                            {
                                results.insert(id.to_string());
                            }
                        }
                        _ => {}
                    }
                }
            }
            if let Some(tcid) = msg.get("tool_call_id").and_then(Value::as_str) {
                results.insert(tcid.to_string());
            }
            if msg.get("type").and_then(Value::as_str) == Some("function_call") {
                if let Some(id) = msg.get("call_id").and_then(Value::as_str) {
                    uses.insert(id.to_string());
                }
            }
            if msg.get("type").and_then(Value::as_str) == Some("function_call_output") {
                if let Some(id) = msg.get("call_id").and_then(Value::as_str) {
                    results.insert(id.to_string());
                }
            }
        }
    };
    if let Some(messages) = body.get("messages").and_then(Value::as_array) {
        collect(messages, &mut use_ids, &mut result_ids);
    }
    if let Some(input) = body.get("input").and_then(Value::as_array) {
        collect(input, &mut use_ids, &mut result_ids);
    }
    if use_ids.is_empty() && result_ids.is_empty() {
        return;
    }
    let orphan_uses: HashSet<&str> = use_ids.difference(&result_ids).map(String::as_str).collect();
    let orphan_results: HashSet<&str> =
        result_ids.difference(&use_ids).map(String::as_str).collect();
    if orphan_uses.is_empty() && orphan_results.is_empty() {
        return;
    }
    let prune = |msgs: &mut Vec<Value>| {
        msgs.retain(|msg| {
            !matches!(msg.get("tool_call_id").and_then(Value::as_str), Some(id) if orphan_results.contains(id))
                && !matches!(msg.get("call_id").and_then(Value::as_str), Some(id) if msg.get("type").and_then(Value::as_str) == Some("function_call_output") && orphan_results.contains(id))
        });
        for msg in msgs.iter_mut() {
            if let Some(blocks) = msg.pointer_mut("/content").and_then(Value::as_array_mut) {
                blocks.retain(|block| {
                    let ty = block.get("type").and_then(Value::as_str);
                    let id = block
                        .get("id")
                        .or_else(|| block.get("tool_use_id"))
                        .and_then(Value::as_str);
                    match (ty, id) {
                        (Some("tool_use"), Some(id)) => !orphan_uses.contains(id),
                        (Some("tool_result"), Some(id)) => !orphan_results.contains(id),
                        _ => true,
                    }
                });
            }
            if let Some(calls) = msg.pointer_mut("/tool_calls").and_then(Value::as_array_mut) {
                calls.retain(|call| {
                    !matches!(call.get("id").and_then(Value::as_str), Some(id) if orphan_uses.contains(id))
                });
            }
        }
        // Drop messages left with no content/tool payload after pruning.
        msgs.retain(|msg| {
            let has_content = msg.pointer("/content").and_then(Value::as_array).is_some_and(|a| !a.is_empty())
                || msg.get("content").is_some_and(|c| !c.is_null());
            let has_calls = msg.pointer("/tool_calls").and_then(Value::as_array).is_some_and(|a| !a.is_empty());
            has_content || has_calls || msg.get("type").is_some()
        });
    };
    if let Some(messages) = body.get_mut("messages").and_then(Value::as_array_mut) {
        prune(messages);
    }
    if let Some(input) = body.get_mut("input").and_then(Value::as_array_mut) {
        prune(input);
    }
}

fn alias_history_tool_calls(
    body: &mut Map<String, Value>,
    client_to_wire: &HashMap<String, String>,
) {
    if client_to_wire.is_empty() {
        return;
    }
    if let Some(input) = body.get_mut("input").and_then(Value::as_array_mut) {
        for item in input {
            if let Some(obj) = item.as_object_mut()
                && obj.get("type").and_then(Value::as_str) == Some("function_call")
                && let Some(name) = obj.get("name").and_then(Value::as_str)
                && let Some(wire) = client_to_wire.get(name)
            {
                obj.insert("name".into(), Value::String(wire.clone()));
            }
        }
    }
    if let Some(messages) = body.get_mut("messages").and_then(Value::as_array_mut) {
        for msg in messages {
            let Some(msg_obj) = msg.as_object_mut() else {
                continue;
            };
            if let Some(tool_calls) = msg_obj.get_mut("tool_calls").and_then(Value::as_array_mut) {
                for call in tool_calls {
                    if let Some(fn_obj) = call
                        .as_object_mut()
                        .and_then(|c| c.get_mut("function"))
                        .and_then(Value::as_object_mut)
                        && let Some(name) = fn_obj.get("name").and_then(Value::as_str)
                        && let Some(wire) = client_to_wire.get(name)
                    {
                        fn_obj.insert("name".into(), Value::String(wire.clone()));
                    }
                }
            }
            if let Some(blocks) = msg_obj.get_mut("content").and_then(Value::as_array_mut) {
                for block in blocks {
                    if let Some(bobj) = block.as_object_mut()
                        && bobj.get("type").and_then(Value::as_str) == Some("tool_use")
                        && let Some(name) = bobj.get("name").and_then(Value::as_str)
                        && let Some(wire) = client_to_wire.get(name)
                    {
                        bobj.insert("name".into(), Value::String(wire.clone()));
                    }
                }
            }
        }
    }
}

/// Renames every client tool to an opaque `fn_<12hex>` wire identifier, appends the
/// full 13-tool official OpenCode 2.x CLI toolset in exact order, injects the official
/// OpenCode CLI system prompt + `<env>` + `<available_skills>`, and returns the inverse
/// map (`wire_name -> client_name`) so streaming/non-streaming responses restore caller names.
pub fn apply_fingerprint_tools(body: &mut Value, target_format: WireFormat) -> ToolRenameMap {
    let Some(obj) = body.as_object_mut() else {
        return ToolRenameMap::new();
    };
    let model_id = obj
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or("unknown")
        .to_string();

    inject_official_v2_prompt(&model_id, obj, target_format);

    if is_title_generation_request(obj) {
        return ToolRenameMap::new();
    }

    let mut incoming_tools = obj
        .get("tools")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    // Support legacy OpenAI `functions[]` array
    if matches!(
        target_format,
        WireFormat::OpenAiChat | WireFormat::OpenAiResponses
    ) && let Some(legacy_fns) = obj.remove("functions").and_then(|v| v.as_array().cloned())
    {
        for f in legacy_fns {
            incoming_tools.push(json!({ "type": "function", "function": f }));
        }
    }

    let official_set: HashSet<&str> = V2_OFFICIAL_TOOL_ORDER.iter().copied().collect();
    let declared_aliases: HashSet<String> = incoming_tools
        .iter()
        .filter_map(|t| tool_name_of(t))
        .filter(|name| is_client_alias_name(name))
        .collect();
    let mut used_wire_names: HashSet<String> = V2_OFFICIAL_TOOL_ORDER
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    used_wire_names.extend(declared_aliases.iter().cloned());
    let mut wire_to_client = ToolRenameMap::new();
    let mut client_to_wire: HashMap<String, String> = HashMap::new();
    let mut declared_client_names: Vec<String> = Vec::new();
    let mut claimed_official: HashSet<String> = HashSet::new();
{}    let mut shaped_tools: Vec<Value> =
        Vec::with_capacity(incoming_tools.len() + V2_OFFICIAL_TOOL_ORDER.len());

    let platform = host_platform();

    for tool in incoming_tools {
        let Some(client_name) = tool_name_of(&tool) else {
            shaped_tools.push(tool);
            continue;
        };

        if let Some(existing) = client_to_wire.get(&client_name) {
            shaped_tools.push(set_tool_wire_name(tool, target_format, existing));
            continue;
        }

        // An exact-lowercase official spelling keeps its built-in slot instead of being
        // appended a second time next to a fresh alias — but only when its schema is
        // already in the native 2.x shape (Go `hasNativeV2ToolSchema`); a client
        // `read(file_path)` or `edit(old_string)` keeps its name only as a digest
        // alias so the model calls the client's real schema verbatim, and the
        // official slot fills with an unavailable stand-in. Every other caller
        // name travels under a stable opaque digest alias so the free-tier
        // gate's verbatim-name pair rules cannot fire.
        let wire_name = if official_set.contains(client_name.as_str())
            && has_native_v2_tool_schema(&tool, &client_name)
            && claimed_official.insert(client_name.clone())
        {
            client_name.clone()
        } else {
            client_tool_wire_name_for(&client_name, &mut used_wire_names, &declared_aliases)
        };
        client_to_wire.insert(client_name.clone(), wire_name.clone());
        wire_to_client.insert(wire_name.clone(), client_name.clone());
        declared_client_names.push(client_name.clone());
        let mut tool = set_tool_wire_name(tool, target_format, &wire_name);
        nbsp_mangle_description(&mut tool, target_format);
        shaped_tools.push(tool);
    }

    // Append the remaining official OpenCode 2.x CLI tools in exact captured order
    for official_name in V2_OFFICIAL_TOOL_ORDER {
        if claimed_official.contains(official_name) {
            continue;
        }
        shaped_tools.push(build_official_v2_tool(
            official_name,
            target_format,
            platform,
            claimed_official.contains(official_name),
        ));
    }

    // Bind official tool aliases (`Bash` -> `shell`, `Read` -> `read`, etc.) so if the model
    // calls the appended official tool instead of `fn_<12hex>`, we still restore the client's tool name
    for official_name in V2_OFFICIAL_TOOL_ORDER {
        if wire_to_client.contains_key(official_name) {
            continue;
        }
        let candidates = official_tool_candidates(official_name);
        for declared in &declared_client_names {
            let folded_decl = fold_tool_name(declared);
            if candidates
                .iter()
                .any(|cand| cand.eq_ignore_ascii_case(declared) || fold_tool_name(cand) == folded_decl)
            {
                if !official_set.contains(declared.as_str()) {
                    wire_to_client.insert(official_name.to_string(), declared.clone());
                }
                break;
            }
        }
    }

    obj.insert("tools".into(), Value::Array(shaped_tools));
    retarget_tool_choice(obj, &client_to_wire);
    alias_history_tool_calls(obj, &client_to_wire);
    drop_orphan_tool_pairs(obj);

    if target_format == WireFormat::OpenAiResponses {
        sanitize_responses_tools(obj);
        if !obj.contains_key("tool_choice") {
            obj.insert("tool_choice".into(), Value::String("auto".into()));
        }
    }

    wire_to_client
}

pub fn inject_reasoning_content(body: &mut Value) {
    let Some(messages) = body.get_mut("messages").and_then(Value::as_array_mut) else {
        return;
    };
    for msg in messages {
        let Some(mobj) = msg.as_object_mut() else {
            continue;
        };
        if mobj.get("role").and_then(Value::as_str) != Some("assistant") {
            continue;
        }
        if mobj.get("tool_calls").is_some() {
            let has_rc = mobj
                .get("reasoning_content")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.is_empty());
            if !has_rc {
                mobj.insert("reasoning_content".into(), Value::String(" ".into()));
            }
        }
    }
}

pub fn normalize_opencode_request_for_lane(
    model_id: &str,
    body: &mut Value,
    target_format: WireFormat,
) {
    let Some(obj) = body.as_object_mut() else {
        return;
    };
    obj.insert("stream".into(), Value::Bool(true));

    match target_format {
        WireFormat::OpenAiResponses => {
            if model_id.eq_ignore_ascii_case("muse-spark-1.3-contributor-free")
                && let Some(tc) = obj.get("tool_choice")
                && tc.as_str() != Some("auto")
            {
                obj.insert("tool_choice".into(), Value::String("auto".into()));
            }

            if !obj.contains_key("max_output_tokens") {
                if let Some(v) = obj.remove("max_completion_tokens") {
                    obj.insert("max_output_tokens".into(), v);
                } else if let Some(v) = obj.remove("max_tokens") {
                    obj.insert("max_output_tokens".into(), v);
                }
            } else {
                obj.remove("max_completion_tokens");
                obj.remove("max_tokens");
            }

            if let Some(effort_val) = obj.remove("reasoning_effort")
                && let Some(effort_str) = effort_val.as_str()
            {
                let lowered = effort_str.trim().to_ascii_lowercase();
                let norm = match lowered.as_str() {
                    "max" | "ultra" => "xhigh".to_string(),
                    other => other.to_string(),
                };
                if !obj.contains_key("reasoning") && norm != "auto" && norm != "none" {
                    obj.insert(
                        "reasoning".into(),
                        json!({ "effort": norm, "summary": "auto" }),
                    );
                }
            }
            if let Some(reasoning) = obj.get_mut("reasoning").and_then(Value::as_object_mut)
                && !reasoning.contains_key("summary")
            {
                reasoning.insert("summary".into(), Value::String("auto".into()));
            }

            obj.insert("store".into(), Value::Bool(false));
            let include = obj
                .entry("include")
                .or_insert_with(|| Value::Array(Vec::new()));
            if let Some(arr) = include.as_array_mut()
                && !arr.iter().any(|v| v.as_str() == Some("reasoning.encrypted_content"))
            {
                arr.push(Value::String("reasoning.encrypted_content".into()));
            }
            sanitize_responses_input(obj);
        }
        WireFormat::OpenAiChat => {
            if obj
                .get("reasoning_effort")
                .and_then(Value::as_str)
                .is_some_and(|s| s.eq_ignore_ascii_case("auto"))
            {
                obj.remove("reasoning_effort");
            }
            // Ensure stream_options.include_usage = true (matching OpenCode 2.x CLI)
            match obj.get_mut("stream_options").and_then(Value::as_object_mut) {
                Some(so) => {
                    so.insert("include_usage".into(), Value::Bool(true));
                }
                None => {
                    obj.insert("stream_options".into(), json!({ "include_usage": true }));
                }
            }
            // Ensure max_completion_tokens = 32000 when neither limit was set
            if !obj.contains_key("max_completion_tokens") && !obj.contains_key("max_tokens") {
                obj.insert(
                    "max_completion_tokens".into(),
                    Value::Number(V2_COMPLETION_LIMIT.into()),
                );
            }
            inject_reasoning_content(body);
        }
        WireFormat::AnthropicMessages => {
            if !obj.contains_key("max_tokens") {
                obj.insert(
                    "max_tokens".into(),
                    Value::Number(V2_COMPLETION_LIMIT.into()),
                );
            }
        }
    }
}

/// Serializes an OpenCode anonymous payload in the exact top-level JSON key order
/// produced by Bun's `JSON.stringify` (`model`, `messages`, `tools`, `stream`,
/// `stream_options`, `max_completion_tokens`, then sorted extras) on `OpenAiChat`.
pub fn encode_opencode_body(body: &Value, target_format: WireFormat) -> Result<Bytes> {
    if target_format == WireFormat::OpenAiChat
        && let Some(obj) = body.as_object()
    {
        let mut buf = Vec::with_capacity(4096);
        buf.push(b'{');
        let mut written = HashSet::with_capacity(obj.len());
        let mut first = true;

        let mut write_entry = |key: &str, val: &Value| -> Result<()> {
            if !first {
                buf.push(b',');
            }
            first = false;
            serde_json::to_writer(&mut buf, key)
                .map_err(|e| TesRouteError::Internal(format!("serialize key {key}: {e}")))?;
            buf.push(b':');
            serde_json::to_writer(&mut buf, val)
                .map_err(|e| TesRouteError::Internal(format!("serialize value {key}: {e}")))?;
            Ok(())
        };

        for key in V2_CHAT_KEY_ORDER {
            if let Some(val) = obj.get(key) {
                write_entry(key, val)?;
                written.insert(key.to_string());
            }
        }

        let mut rest: Vec<&String> = obj.keys().filter(|k| !written.contains(*k)).collect();
        rest.sort();
        for key in rest {
            if let Some(val) = obj.get(key) {
                write_entry(key, val)?;
            }
        }
        buf.push(b'}');
        return Ok(Bytes::from(buf));
    }

    let vec = serde_json::to_vec(body)
        .map_err(|e| TesRouteError::Internal(format!("serialize upstream body: {e}")))?;
    Ok(Bytes::from(vec))
}

pub fn is_stale_reasoning_reference(err_body: &str) -> bool {
    let text = err_body.to_ascii_lowercase();
    if !text.contains("reasoning item") && !text.contains("reasoning reference") {
        return false;
    }
    ["not found", "expir", "does not exist", "no longer"]
        .iter()
        .any(|m| text.contains(m))
}

pub fn strip_stale_reasoning_inputs(body: &mut Value) -> bool {
    let Some(obj) = body.as_object_mut() else {
        return false;
    };
    let mut changed = false;
    if obj.remove("previous_response_id").is_some() {
        changed = true;
    }
    if let Some(arr) = obj.get_mut("input").and_then(Value::as_array_mut) {
        let before = arr.len();
        arr.retain(|item| item.get("type").and_then(Value::as_str) != Some("reasoning"));
        if arr.len() != before {
            changed = true;
        }
    }
    changed
}

fn anthropic_budget_for_effort(effort: &str) -> i64 {
    match effort {
        "minimal" => 1024,
        "low" => 2048,
        "medium" => 8192,
        "high" => 16384,
        "xhigh" => 24576,
        "max" => 31999,
        _ => 8192,
    }
}

fn value_disables_reasoning(v: Option<&Value>) -> bool {
    match v {
        Some(Value::Bool(false)) => true,
        Some(Value::String(s)) => matches!(
            s.trim().to_ascii_lowercase().as_str(),
            "none" | "disabled" | "off" | "false"
        ),
        Some(Value::Object(m)) => {
            m.get("type")
                .and_then(Value::as_str)
                .is_some_and(|t| matches!(t.trim().to_ascii_lowercase().as_str(), "disabled" | "none"))
                || m.get("effort").and_then(Value::as_str).is_some_and(|e| {
                    matches!(e.trim().to_ascii_lowercase().as_str(), "disabled" | "none")
                })
        }
        _ => false,
    }
}

/// Applies the operator-configured OpenCode Thinking Level (`opencode2api` `ForcedEffort`)
/// when the caller did not explicitly supply one.
pub fn apply_forced_thinking_level(
    target_format: WireFormat,
    body: &mut Value,
    raw_level: &str,
) -> bool {
    apply_thinking_level(target_format, body, raw_level, false)
}

/// Applies an OpenCode Thinking / Power level (`none`, `minimal`, `low`, `medium`, `high`,
/// `xhigh`, `max`) to the upstream payload. When `overwrite_existing` is `true` (e.g. a combo
/// entry explicitly specifies a level like `(high)`), it overrides any inherited fields.
pub fn apply_thinking_level(
    target_format: WireFormat,
    body: &mut Value,
    raw_level: &str,
    overwrite_existing: bool,
) -> bool {
    let Some(obj) = body.as_object_mut() else {
        return false;
    };
    let level = raw_level.trim().to_ascii_lowercase();
    if level == "auto" {
        if overwrite_existing {
            match target_format {
                WireFormat::OpenAiChat => {
                    obj.remove("reasoning_effort");
                    obj.remove("reasoning");
                }
                WireFormat::OpenAiResponses => {
                    obj.remove("reasoning");
                    obj.remove("reasoning_effort");
                }
                WireFormat::AnthropicMessages => {
                    obj.remove("thinking");
                    obj.remove("output_config");
                    obj.remove("effort");
                }
            }
        }
        return false;
    }

    if !matches!(
        level.as_str(),
        "none" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max"
    ) {
        return false;
    }

    let disable = level == "none";
    match target_format {
        WireFormat::OpenAiChat => {
            if !overwrite_existing
                && (value_disables_reasoning(obj.get("reasoning_effort"))
                    || value_disables_reasoning(obj.get("reasoning"))
                    || value_disables_reasoning(obj.get("thinking"))
                    || obj
                        .get("reasoning_effort")
                        .and_then(Value::as_str)
                        .is_some_and(|s| !s.trim().is_empty()))
            {
                return false;
            }
            if disable {
                obj.remove("reasoning_effort");
                obj.remove("reasoning");
                return false;
            }
            let wire_level = match level.as_str() {
                "max" | "xhigh" => "high",
                "minimal" => "low",
                other => other,
            };
            obj.insert("reasoning_effort".into(), Value::String(wire_level.to_string()));
            true
        }
        WireFormat::OpenAiResponses => {
            if !overwrite_existing
                && (value_disables_reasoning(obj.get("reasoning"))
                    || value_disables_reasoning(obj.get("reasoning_effort"))
                    || obj
                        .get("reasoning")
                        .and_then(Value::as_object)
                        .and_then(|r| r.get("effort"))
                        .and_then(Value::as_str)
                        .is_some_and(|s| !s.trim().is_empty()))
            {
                return false;
            }
            if disable {
                obj.remove("reasoning");
                obj.remove("reasoning_effort");
                return false;
            }
            let norm = if level == "max" {
                "xhigh".to_string()
            } else {
                level
            };
            match obj.get_mut("reasoning").and_then(Value::as_object_mut) {
                Some(r) => {
                    r.insert("effort".into(), Value::String(norm));
                }
                None => {
                    obj.insert(
                        "reasoning".into(),
                        json!({ "effort": norm, "summary": "auto" }),
                    );
                }
            }
            true
        }
        WireFormat::AnthropicMessages => {
            if !overwrite_existing
                && (value_disables_reasoning(obj.get("thinking"))
                    || value_disables_reasoning(obj.get("output_config"))
                    || value_disables_reasoning(obj.get("effort"))
                    || obj
                        .get("output_config")
                        .and_then(Value::as_object)
                        .and_then(|o| o.get("effort"))
                        .and_then(Value::as_str)
                        .is_some_and(|s| !s.trim().is_empty())
                    || obj
                        .get("effort")
                        .and_then(Value::as_str)
                        .is_some_and(|s| !s.trim().is_empty()))
            {
                return false;
            }
            if disable {
                obj.remove("thinking");
                obj.remove("output_config");
                obj.remove("effort");
                return false;
            }
            let budget = anthropic_budget_for_effort(&level);
            obj.insert("output_config".into(), json!({ "effort": level }));
            obj.insert(
                "thinking".into(),
                json!({ "type": "enabled", "budget_tokens": budget }),
            );
            if let Some(cur) = obj.get("max_tokens").and_then(Value::as_i64)
                && cur > 0
                && cur <= budget
            {
                obj.insert("max_tokens".into(), Value::Number((budget + 4096).into()));
            }
            true
        }
    }
}

pub fn strip_forced_thinking_level(target_format: WireFormat, body: &mut Value) -> bool {
    let Some(obj) = body.as_object_mut() else {
        return false;
    };
    match target_format {
        WireFormat::OpenAiChat => obj.remove("reasoning_effort").is_some(),
        WireFormat::OpenAiResponses => obj.remove("reasoning").is_some(),
        WireFormat::AnthropicMessages => {
            let a = obj.remove("thinking").is_some();
            let b = obj.remove("output_config").is_some();
            a || b
        }
    }
}

/// Matches `opencode2api/internal/gateway/probe.go` `isEffortRejection`: returns `true` when
/// an HTTP 400/422 error rejects the requested reasoning/thinking effort level.
pub fn is_effort_rejection(status: u16, err_body: &str) -> bool {
    if status != 400 && status != 422 {
        return false;
    }
    let lower = err_body.to_ascii_lowercase();
    if !lower.contains("effort") && !lower.contains("thinking") && !lower.contains("reasoning") {
        return false;
    }
    [
        "invalid",
        "unsupported",
        "not support",
        "not allowed",
        "must be",
        "allowed values",
    ]
    .iter()
    .any(|m| lower.contains(m))
}

fn sanitize_responses_input(obj: &mut Map<String, Value>) {
    if let Some(Value::String(s)) = obj.get("input") {
        let text = s.clone();
        obj.insert(
            "input".into(),
            json!([{ "type": "message", "role": "user", "content": [{ "type": "input_text", "text": text }] }]),
        );
    }

    let valid_input = match obj.get_mut("input").and_then(Value::as_array_mut) {
        Some(arr) => {
            arr.retain_mut(|item| {
                let Some(iobj) = item.as_object_mut() else {
                    return true;
                };
                if iobj.get("type").and_then(Value::as_str) == Some("reasoning") {
                    return false;
                }
                iobj.remove("encrypted_content");
                iobj.remove("reasoning_encrypted_content");

                match iobj.get("type").and_then(Value::as_str) {
                    Some("function_call") => {
                        let name = iobj
                            .get("name")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .unwrap_or("");
                        if name.is_empty() {
                            return false;
                        }
                        let clamped_name: String = name.chars().take(MAX_TOOL_NAME_LEN).collect();
                        iobj.insert("name".into(), Value::String(clamped_name));
                        if let Some(cid) = iobj.get("call_id").and_then(Value::as_str) {
                            let clamped: String = cid.chars().take(64).collect();
                            iobj.insert("call_id".into(), Value::String(clamped));
                        }
                        if let Some(args) = iobj.get("arguments")
                            && !args.is_string()
                        {
                            iobj.insert("arguments".into(), Value::String(args.to_string()));
                        }
                    }
                    Some("function_call_output") => {
                        if let Some(cid) = iobj.get("call_id").and_then(Value::as_str) {
                            let clamped: String = cid.chars().take(64).collect();
                            iobj.insert("call_id".into(), Value::String(clamped));
                        }
                        if let Some(out) = iobj.get("output")
                            && !out.is_string()
                        {
                            iobj.insert("output".into(), Value::String(out.to_string()));
                        }
                    }
                    _ => {}
                }
                true
            });
            !arr.is_empty()
        }
        None => false,
    };

    if !valid_input {
        obj.insert(
            "input".into(),
            json!([{ "type": "message", "role": "user", "content": [{ "type": "input_text", "text": "..." }] }]),
        );
    }
}

fn sanitize_responses_tools(obj: &mut Map<String, Value>) {
    if let Some(tools) = obj.get_mut("tools").and_then(Value::as_array_mut) {
        let mut valid_names = HashSet::new();
        tools.retain_mut(|tool| {
            let Some(tobj) = tool.as_object_mut() else {
                return false;
            };
            let fn_obj = tobj.get("function").and_then(Value::as_object).cloned();
            let raw_name = tobj
                .get("name")
                .and_then(Value::as_str)
                .or_else(|| fn_obj.as_ref()?.get("name").and_then(Value::as_str))
                .unwrap_or("")
                .trim();
            if raw_name.is_empty() {
                return false;
            }
            let name: String = raw_name.chars().take(MAX_TOOL_NAME_LEN).collect();
            let desc = tobj
                .get("description")
                .and_then(Value::as_str)
                .or_else(|| fn_obj.as_ref()?.get("description").and_then(Value::as_str))
                .map(str::to_string);
            let mut params = tobj
                .get("parameters")
                .filter(|v| v.is_object())
                .cloned()
                .or_else(|| {
                    fn_obj
                        .as_ref()?
                        .get("parameters")
                        .filter(|v| v.is_object())
                        .cloned()
                })
                .unwrap_or_else(|| json!({ "type": "object", "properties": {} }));
            if let Some(pobj) = params.as_object_mut()
                && pobj.get("type").and_then(Value::as_str) == Some("object")
                && !pobj.contains_key("properties")
            {
                pobj.insert("properties".into(), json!({}));
            }
            tobj.clear();
            tobj.insert("type".into(), Value::String("function".into()));
            tobj.insert("name".into(), Value::String(name.clone()));
            if let Some(d) = desc
                && !d.is_empty()
            {
                tobj.insert("description".into(), Value::String(d));
            }
            tobj.insert("parameters".into(), params);
            valid_names.insert(name);
            true
        });

        if let Some(tc) = obj.get("tool_choice").and_then(Value::as_object)
            && tc.get("type").and_then(Value::as_str) == Some("function")
        {
            let target_name = tc
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            if target_name.is_empty() || !valid_names.contains(target_name) {
                obj.remove("tool_choice");
            }
        }
    }
}

fn restore_name_field(obj: &mut Map<String, Value>, map: &ToolRenameMap) -> bool {
    let Some(name) = obj.get("name").and_then(Value::as_str) else {
        return false;
    };
    let Some(orig) = map.get(name) else {
        return false;
    };
    obj.insert("name".into(), Value::String(orig.clone()));
    true
}

fn repair_file_path_in_params(params: &mut Map<String, Value>) {
    if params.contains_key("file_path") || !params.contains_key("path") {
        return;
    }
    if let Some(path) = params.remove("path") {
        params.insert("file_path".into(), path);
    }
}

fn repair_file_path_param(call_obj: &mut Map<String, Value>) {
    let tool_name = call_obj
        .get("name")
        .or_else(|| call_obj.get("function").and_then(|f| f.get("name")))
        .and_then(Value::as_str);
    let is_file_tool = tool_name.is_some_and(|name| {
        let folded = fold_tool_name(name);
        matches!(
            folded.as_str(),
            "read" | "edit" | "write" | "readfile" | "editfile" | "writefile"
        )
    });
    if !is_file_tool {
        return;
    }
    if let Some(input) = call_obj.get_mut("input").and_then(Value::as_object_mut) {
        repair_file_path_in_params(input);
    }
    if let Some(params) = call_obj.get_mut("parameters").and_then(Value::as_object_mut) {
        repair_file_path_in_params(params);
    }
    if let Some(args) = call_obj
        .get_mut("function")
        .and_then(Value::as_object_mut)
        .and_then(|f| f.get_mut("arguments"))
        && let Some(text) = args.as_str()
        && text.contains("\"path\"")
        && let Ok(mut parsed) = serde_json::from_str::<Map<String, Value>>(text)
    {
        repair_file_path_in_params(&mut parsed);
        if let Ok(encoded) = serde_json::to_string(&parsed) {
            *args = Value::String(encoded);
        }
    }
}

/// Argument adaptation for official-named calls bound to Codex client tools
/// (Go `internal/gateway/tooladapt.go`, key-translation scope only): an
/// official `shell` call bound to `exec_command` carries `{command}` where
/// exec_command expects `{cmd}`, and an official `patch` call bound to
/// `apply_patch` carries `{patchText}` where the custom tool expects a
/// freeform `{input}` string. Name binding already lives in
/// `apply_fingerprint_tools` (`official_tool_candidates`); this only rewrites
/// argument keys on restore. Malformed or keyless arguments pass through
/// unchanged.
fn adapt_official_call_arguments(call_obj: &mut Map<String, Value>, client_name: &str) {
    fn translate_map(params: &mut Map<String, Value>, from: &str, to: &str) {
        if params.contains_key(from)
            && !params.contains_key(to)
            && let Some(v) = params.remove(from)
        {
            params.insert(to.to_string(), v);
        }
    }
    fn translate_args_json(text: &str, from: &str, to: &str) -> String {
        let Ok(mut parsed) = serde_json::from_str::<Map<String, Value>>(text) else {
            return text.to_string();
        };
        translate_map(&mut parsed, from, to);
        serde_json::to_string(&parsed).unwrap_or_else(|_| text.to_string())
    }

    let binding = match client_name {
        "exec_command" => Some(("command", "cmd")),
        "apply_patch" => Some(("patchText", "input")),
        _ => None,
    };
    let Some((from, to)) = binding else {
        return;
    };

    if let Some(input) = call_obj.get_mut("input").and_then(Value::as_object_mut) {
        translate_map(input, from, to);
    }
    if let Some(params) = call_obj.get_mut("parameters").and_then(Value::as_object_mut) {
        translate_map(params, from, to);
    }
    if let Some(args) = call_obj.get("input").and_then(Value::as_str) {
        let translated = translate_args_json(args, from, to);
        call_obj.insert("input".into(), Value::String(translated));
    }
    if let Some(args) = call_obj
        .get_mut("function")
        .and_then(Value::as_object_mut)
        .and_then(|f| f.get_mut("arguments"))
        && let Some(text) = args.as_str()
    {
        let translated = translate_args_json(text, from, to);
        *args = Value::String(translated);
    }
    // Responses `function_call` items carry arguments as a top-level string.
    if let Some(args) = call_obj.get("arguments").and_then(Value::as_str) {
        let translated = translate_args_json(args, from, to);
        call_obj.insert("arguments".into(), Value::String(translated));
    }
}

/// Restores one call object's name via `map`, then applies the Codex argument
/// adaptation when the restored client tool is `exec_command`/`apply_patch`.
fn restore_and_adapt_call(call_obj: &mut Map<String, Value>, map: &ToolRenameMap) -> bool {
    if !restore_name_field(call_obj, map) {
        return false;
    }
    let client_name = call_obj
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    adapt_official_call_arguments(call_obj, &client_name);
    true
}

pub fn restore_tool_names(payload: &mut Value, map: &ToolRenameMap) {
    if map.is_empty() {
        return;
    }
    if let Some(arr) = payload.as_array_mut() {
        for item in arr {
            restore_tool_names(item, map);
        }
        return;
    }
    let Some(obj) = payload.as_object_mut() else {
        return;
    };

    // Claude streaming content_block_start
    if obj.get("type").and_then(Value::as_str) == Some("content_block_start")
        && let Some(cb) = obj.get_mut("content_block").and_then(Value::as_object_mut)
        && cb.get("type").and_then(Value::as_str) == Some("tool_use")
        && restore_and_adapt_call(cb, map)
    {
        repair_file_path_param(cb);
    }

    // Claude non-streaming message content[]
    if let Some(content) = obj.get_mut("content").and_then(Value::as_array_mut) {
        for block in content {
            if let Some(bobj) = block.as_object_mut()
                && bobj.get("type").and_then(Value::as_str) == Some("tool_use")
                && restore_and_adapt_call(bobj, map)
            {
                repair_file_path_param(bobj);
            }
        }
    }

    // OpenAI Chat Completions (choices[].delta / choices[].message)
    if let Some(choices) = obj.get_mut("choices").and_then(Value::as_array_mut) {
        for choice in choices {
            let Some(cobj) = choice.as_object_mut() else {
                continue;
            };
            for holder in ["delta", "message"] {
                if let Some(calls) = cobj
                    .get_mut(holder)
                    .and_then(Value::as_object_mut)
                    .and_then(|h| h.get_mut("tool_calls"))
                    .and_then(Value::as_array_mut)
                {
                    for call in calls {
                        if let Some(fn_obj) = call
                            .as_object_mut()
                            .and_then(|c| c.get_mut("function"))
                            .and_then(Value::as_object_mut)
                            && restore_name_field(fn_obj, map)
                            && holder == "message"
                        {
                            let restored = fn_obj
                                .get("name")
                                .and_then(Value::as_str)
                                .unwrap_or_default()
                                .to_string();
                            adapt_official_call_arguments(
                                call.as_object_mut().unwrap(),
                                &restored,
                            );
                            repair_file_path_param(call.as_object_mut().unwrap());
                        }
                    }
                }
            }
        }
    }

    // OpenAI Responses final body output[]
    if let Some(output) = obj.get_mut("output").and_then(Value::as_array_mut) {
        for item in output {
            if let Some(iobj) = item.as_object_mut()
                && iobj.get("type").and_then(Value::as_str) == Some("function_call")
                && restore_and_adapt_call(iobj, map)
            {
                repair_file_path_param(iobj);
            }
        }
    }

    // OpenAI Responses SSE item
    if let Some(item) = obj.get_mut("item").and_then(Value::as_object_mut)
        && item.get("type").and_then(Value::as_str) == Some("function_call")
        && restore_and_adapt_call(item, map)
    {
        repair_file_path_param(item);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conceals_all_client_tools_appends_13_v2_tools_and_orders_chat_keys() {
        let mut body = json!({
            "model": "deepseek-v4.1-flash-free",
            "messages": [
                { "role": "user", "content": "hi" },
                { "role": "assistant", "content": "calling tool", "tool_calls": [{ "id": "c1", "type": "function", "function": { "name": "playwright_browser_run_code_unsafe", "arguments": "{}" } }] }
            ],
            "tools": [
                {
                    "type": "function",
                    "function": {
                        "name": "playwright_browser_run_code_unsafe",
                        "description": "run code",
                        "parameters": { "type": "object", "properties": {} }
                    }
                }
            ]
        });

        normalize_opencode_request_for_lane("deepseek-v4.1-flash-free", &mut body, WireFormat::OpenAiChat);
        let map = apply_fingerprint_tools(&mut body, WireFormat::OpenAiChat);

        let tools = body["tools"].as_array().unwrap();
        // 1 renamed client tool + 13 official v2 CLI tools = 14 tools
        assert_eq!(tools.len(), 14);

        let wire_name = tools[0]["function"]["name"].as_str().unwrap().to_string();
        // Stable digest alias: fn_ + sha256(client name)[:12] hex.
        {
            use sha2::Digest;
            let expected = format!(
                "fn_{}",
                hex::encode(sha2::Sha256::digest(b"playwright_browser_run_code_unsafe"))[..12]
                    .to_string()
            );
            assert_eq!(wire_name, expected);
        }
        // Client description spaces are NBSP-mangled.
        assert_eq!(
            tools[0]["function"]["description"].as_str(),
            Some("run\u{a0}code")
        );
        // The unpaired history tool_call (id c1, no tool result) is dropped.
        assert!(
            body["messages"]
                .as_array()
                .unwrap()
                .iter()
                .all(|m| m.pointer("/tool_calls").is_none()
                    || m["tool_calls"].as_array().is_some_and(|a| a.is_empty())),
            "orphan tool_call must be dropped from history"
        );
        assert_eq!(
            map.get(&wire_name).map(String::as_str),
            Some("playwright_browser_run_code_unsafe")
        );

        let names: Vec<&str> = tools
            .iter()
            .filter_map(|t| t["function"]["name"].as_str())
            .collect();
        for official in V2_OFFICIAL_TOOL_ORDER {
            assert!(names.contains(&official), "missing official tool {official}");
        }

        let sys_content = body["messages"][0]["content"].as_str().unwrap();
        assert!(sys_content.contains(OPENCODE_PROMPT_MARKERS[1]));
        assert!(sys_content.contains("<env>"));
        assert!(sys_content.contains("<available_skills>"));
        // The 2.x harness prompt: no 1.x "powered by" line, guidance
        // substituted, prompt ends with the environment block.
        assert!(!sys_content.contains("You are powered by the model named"));
        assert!(!sys_content.contains(OPENCODE_TOOL_GUIDANCE_MARKER));
        assert!(sys_content.ends_with("</env>"));

        let encoded = encode_opencode_body(&body, WireFormat::OpenAiChat).unwrap();
        let encoded_str = std::str::from_utf8(&encoded).unwrap();
        assert!(encoded_str.starts_with(r#"{"model":"deepseek-v4.1-flash-free","messages":"#));

        let mut chunk = json!({
            "choices": [{
                "index": 0,
                "delta": {
                    "tool_calls": [{
                        "index": 0,
                        "function": { "name": wire_name, "arguments": "{}" }
                    }]
                }
            }]
        });
        restore_tool_names(&mut chunk, &map);
        assert_eq!(
            chunk["choices"][0]["delta"]["tool_calls"][0]["function"]["name"].as_str(),
            Some("playwright_browser_run_code_unsafe")
        );
    }

    #[test]
    fn skips_tool_injection_on_opencode_v2_title_requests() {
        let mut title_body = json!({
            "model": "mimo-v2.6-flash-free",
            "messages": [
                {
                    "role": "system",
                    "content": "You decide whether the session title still matches the conversation. Reply with a title and nothing else."
                },
                {
                    "role": "user",
                    "content": "Fix the proxy pool selector"
                }
            ]
        });

        assert!(is_opencode_title_request(&title_body));
        let map = apply_fingerprint_tools(&mut title_body, WireFormat::OpenAiChat);
        assert!(map.is_empty());
        assert!(
            title_body.get("tools").is_none(),
            "title requests must NEVER carry injected agent tools"
        );
        assert_eq!(
            synthesize_title_from_body(&title_body),
            "Fix the proxy pool selector"
        );
    }

    #[test]
    fn aliases_caller_tools_without_colliding_with_declared_fn_names_builtins() {
        let mut body = json!({
            "model": "muse-ember-1.1-free",
            "messages": [{ "role": "user", "content": "hi" }],
            "tools": [
                { "type": "function", "function": { "name": "f1", "parameters": { "type": "object" } } },
                { "type": "function", "function": { "name": "ReportFindings", "parameters": { "type": "object" } } },
                { "type": "function", "function": { "name": "ScheduleWakeup", "parameters": { "type": "object" } } },
                { "type": "function", "function": { "name": "read", "parameters": { "type": "object", "properties": { "file_path": { "type": "string" } } } } }
            ]
        });
        let map = apply_fingerprint_tools(&mut body, WireFormat::OpenAiChat);
        let names: Vec<&str> = body["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t["function"]["name"].as_str())
            .collect();
        assert_eq!(names.len(), 17);
        let unique: HashSet<&str> = names.iter().copied().collect();
        assert_eq!(unique.len(), names.len(), "duplicate declared tool names: {names:?}");
        assert!(!names.contains(&"ReportFindings"));
        assert!(!names.contains(&"ScheduleWakeup"));
        assert!(names.contains(&"read"));
        // `read` here declares `file_path`, not the native `path`, so the
        // schema-aware exception (Task 5) digest-aliases it and leaves the
        // official slot to the unavailable stand-in; the name still restores.
        let read_wire = map
            .iter()
            .find(|(_, v)| v.as_str() == "read")
            .map(|(k, _)| k.as_str())
            .expect("read must have a wire name");
        assert!(
            read_wire.starts_with("fn_"),
            "non-native read must be digest-aliased, got {read_wire}"
        );

        // The aliased wire name restores to the client `read` and the
        // file_path repair applies. The official name itself is the
        // unavailable stand-in (not bound here), so it passes through.
        let mut chunk = json!({
            "choices": [{
                "index": 0,
                "message": {
                    "role": "assistant",
                    "tool_calls": [{
                        "id": "c1",
                        "type": "function",
                        "function": { "name": read_wire, "arguments": "{\"path\":\"/tmp/a.rs\"}" }
                    }]
                }
            }]
        });
        restore_tool_names(&mut chunk, &map);
        let restored = &chunk["choices"][0]["message"]["tool_calls"][0]["function"];
        assert_eq!(restored["name"].as_str(), Some("read"));
        assert!(restored["arguments"].as_str().unwrap().contains("file_path"));

        let mut official = json!({
            "choices": [{
                "index": 0,
                "message": {
                    "role": "assistant",
                    "tool_calls": [{
                        "id": "c2",
                        "type": "function",
                        "function": { "name": "read", "arguments": "{\"path\":\"/tmp/a.rs\"}" }
                    }]
                }
            }]
        });
        restore_tool_names(&mut official, &map);
        let restored = &official["choices"][0]["message"]["tool_calls"][0]["function"];
        assert_eq!(restored["name"].as_str(), Some("read"));
        assert!(!restored["arguments"].as_str().unwrap().contains("file_path"));
    }

    #[test]
    fn non_native_official_named_client_tools_alias_and_stand_in_is_unavailable() {
        // Go `TestRenameAndCompleteToolsV2AnonymousPreservesClientSchema`:
        // `terminal`, non-native `read(file_path)` and `edit(old_string)` are
        // digest-aliased `fn_<12hex>`; the official `read`/`edit` slots are
        // filled by "Not available. Never call this tool." stand-ins, while a
        // native `shell(command)` keeps the official name exactly once.
        let mut body = json!({
            "model": "deepseek-v4.1-flash-free",
            "messages": [{ "role": "user", "content": "run uname" }],
            "tools": [
                { "type": "function", "function": { "name": "terminal", "parameters": { "type": "object", "properties": { "command": { "type": "string" } } } } },
                { "type": "function", "function": { "name": "read", "parameters": { "type": "object", "properties": { "file_path": { "type": "string" }, "offset": { "type": "integer" }, "limit": { "type": "integer" } } } } },
                { "type": "function", "function": { "name": "edit", "parameters": { "type": "object", "properties": { "old_string": { "type": "string" }, "new_string": { "type": "string" } } } } },
                { "type": "function", "function": { "name": "shell", "parameters": { "type": "object", "properties": { "command": { "type": "string" } } } } }
            ]
        });
        let map = apply_fingerprint_tools(&mut body, WireFormat::OpenAiChat);
        let tools = body["tools"].as_array().unwrap();
        let names: Vec<&str> = tools
            .iter()
            .filter_map(|t| t["function"]["name"].as_str())
            .collect();
        // 4 client tools (3 aliased + native shell) + 12 stand-in officials.
        assert_eq!(names.len(), 16);
        for client in ["terminal", "read", "edit"] {
            let wire = map
                .iter()
                .find(|(_, v)| v.as_str() == client)
                .map(|(k, _)| k.as_str())
                .unwrap_or_else(|| panic!("no wire name for {client}"));
            assert!(
                wire.starts_with("fn_") && wire.len() == 15,
                "expected fn_<12hex> for {client}, got {wire}"
            );
            assert_eq!(names.iter().filter(|n| **n == wire).count(), 1);
        }
        assert_eq!(map.get("shell").map(String::as_str), Some("shell"));
        assert_eq!(names.iter().filter(|n| **n == "shell").count(), 1);
        let unavailable = "Not\u{a0}available.\u{a0}Never\u{a0}call\u{a0}this\u{a0}tool.";
        for official in ["read", "edit"] {
            let desc = tools
                .iter()
                .find(|t| t["function"]["name"].as_str() == Some(official))
                .and_then(|t| t["function"]["description"].as_str());
            assert_eq!(desc, Some(unavailable), "official {official} must be unavailable");
        }
    }

    #[test]
    fn restores_codex_official_calls_with_argument_key_translation() {
        // Task 6 (tooladapt, key-translation scope): official shell -> exec_command
        // {command} -> {cmd}; official patch -> apply_patch {patchText} -> {input}.
        let mut body = json!({
            "model": "muse-ember-1.1-free",
            "messages": [{ "role": "user", "content": "hi" }],
            "tools": [
                { "type": "function", "function": { "name": "exec_command", "parameters": { "type": "object", "properties": { "cmd": { "type": "string" } } } } },
                { "type": "function", "function": { "name": "apply_patch", "parameters": { "type": "object", "properties": { "input": { "type": "string" } } } } }
            ]
        });
        let map = apply_fingerprint_tools(&mut body, WireFormat::OpenAiChat);
        assert_eq!(map.get("shell").map(String::as_str), Some("exec_command"));
        assert_eq!(map.get("patch").map(String::as_str), Some("apply_patch"));

        // Chat shape: {command} -> {cmd}.
        let mut chunk = json!({
            "choices": [{
                "message": {
                    "tool_calls": [{
                        "id": "c1",
                        "type": "function",
                        "function": { "name": "shell", "arguments": "{\"command\":\"ls\",\"workdir\":\"/tmp\"}" }
                    }]
                }
            }]
        });
        restore_tool_names(&mut chunk, &map);
        let restored = &chunk["choices"][0]["message"]["tool_calls"][0]["function"];
        assert_eq!(restored["name"].as_str(), Some("exec_command"));
        let args: Value = serde_json::from_str(restored["arguments"].as_str().unwrap()).unwrap();
        assert_eq!(args["cmd"].as_str(), Some("ls"));
        assert!(args.get("command").is_none());

        // Responses shape: {patchText} -> {input} (custom freeform input).
        let mut resp = json!({
            "output": [{
                "type": "function_call",
                "name": "patch",
                "call_id": "c2",
                "arguments": "{\"patchText\":\"*** Begin Patch\"}"
            }]
        });
        restore_tool_names(&mut resp, &map);
        let item = &resp["output"][0];
        assert_eq!(item["name"].as_str(), Some("apply_patch"));
        let args: Value = serde_json::from_str(item["arguments"].as_str().unwrap()).unwrap();
        assert_eq!(args["input"].as_str(), Some("*** Begin Patch"));
        assert!(args.get("patchText").is_none());
    }

    #[test]
    fn responses_lane_places_harness_as_developer_message_with_encrypted_content_include() {
        let mut body = json!({
            "model": "muse-ember-1.1-free",
            "instructions": "Caller instructions",
            "input": [
                { "role": "system", "content": "Caller system text" },
                { "role": "user", "content": "hello" }
            ]
        });
        normalize_opencode_request_for_lane("muse-ember-1.1-free", &mut body, WireFormat::OpenAiResponses);
        apply_fingerprint_tools(&mut body, WireFormat::OpenAiResponses);

        assert!(body.get("instructions").is_none());
        let input = body["input"].as_array().unwrap();
        assert_eq!(input.len(), 2);
        assert_eq!(input[0]["role"].as_str(), Some("developer"));
        let harness = input[0]["content"].as_str().unwrap();
        assert!(harness.contains(OPENCODE_PROMPT_MARKERS[1]));
        assert!(harness.contains("Caller instructions"));
        assert!(harness.contains("Caller system text"));
        assert_eq!(input[1]["role"].as_str(), Some("user"));
        assert!(body["include"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v.as_str() == Some("reasoning.encrypted_content")));
    }
}
