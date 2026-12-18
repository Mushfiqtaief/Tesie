pub mod chat_claude;
pub mod chat_responses;
pub mod sse;

use bytes::Bytes;
use serde_json::Value;
use tesie_core::WireFormat;

use crate::opencode::fingerprint::{restore_tool_names, ToolRenameMap};
use chat_claude::{
    chat_request_to_claude, claude_request_to_chat, flush_chat_to_claude,
    translate_chat_chunk_to_claude, translate_claude_event_to_chat, ChatToClaudeStreamState,
    ClaudeToChatStreamState,
};
use chat_responses::{
    chat_request_to_responses, flush_chat_to_responses, responses_request_to_chat,
    translate_chat_chunk_to_responses, translate_responses_event_to_chat,
    ChatToResponsesStreamState, ResponsesToChatStreamState,
};
use sse::{format_sse_done, format_sse_frame, SseBuffer, SseEvent, UsageAccumulator};

pub fn translate_request(
    source: WireFormat,
    target: WireFormat,
    model: &str,
    body: &Value,
) -> Value {
    if source == target {
        let mut out = body.clone();
        if let Some(obj) = out.as_object_mut() {
            obj.insert("model".into(), Value::String(model.to_string()));
        }
        return out;
    }

    // Pivot through OpenAI Chat when source != target
    let chat_body = match source {
        WireFormat::OpenAiChat => {
            let mut c = body.clone();
            if let Some(obj) = c.as_object_mut() {
                obj.insert("model".into(), Value::String(model.to_string()));
            }
            c
        }
        WireFormat::OpenAiResponses => responses_request_to_chat(model, body),
        WireFormat::AnthropicMessages => claude_request_to_chat(model, body),
    };

    match target {
        WireFormat::OpenAiChat => chat_body,
        WireFormat::OpenAiResponses => chat_request_to_responses(model, &chat_body),
        WireFormat::AnthropicMessages => chat_request_to_claude(model, &chat_body),
    }
}

pub struct StreamTranslator {
    source: WireFormat,
    target: WireFormat,
    model: String,
    rename_map: ToolRenameMap,
    sse_buf: SseBuffer,
    pub usage: UsageAccumulator,
    resp_to_chat: ResponsesToChatStreamState,
    claude_to_chat: ClaudeToChatStreamState,
    chat_to_resp: ChatToResponsesStreamState,
    chat_to_claude: ChatToClaudeStreamState,
    done_emitted: bool,
    pub stream_error: Option<String>,
    pub seen_events: Vec<String>,
    pub last_event_snippet: Option<String>,
}

fn extract_stream_error_message(ev_type: &str, payload: &Value) -> Option<String> {
    let err_obj = payload
        .get("error")
        .filter(|e| !e.is_null())
        .or_else(|| {
            payload
                .get("response")
                .and_then(|r| r.get("error"))
                .filter(|e| !e.is_null())
        });
    if let Some(err) = err_obj {
        let msg = err
            .get("message")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| err.to_string());
        return Some(msg.chars().take(600).collect());
    }
    if matches!(ev_type, "error" | "response.failed") {
        let msg = payload
            .get("message")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| payload.to_string());
        return Some(msg.chars().take(600).collect());
    }
    None
}

impl StreamTranslator {
    pub fn new(
        source: WireFormat,
        target: WireFormat,
        model: String,
        rename_map: ToolRenameMap,
    ) -> Self {
        Self {
            source,
            target,
            model,
            rename_map,
            sse_buf: SseBuffer::default(),
            usage: UsageAccumulator::default(),
            resp_to_chat: ResponsesToChatStreamState::default(),
            claude_to_chat: ClaudeToChatStreamState::default(),
            chat_to_resp: ChatToResponsesStreamState::default(),
            chat_to_claude: ChatToClaudeStreamState::default(),
            done_emitted: false,
            stream_error: None,
            seen_events: Vec::new(),
            last_event_snippet: None,
        }
    }

    pub fn push_bytes(&mut self, chunk: &[u8]) -> Vec<Bytes> {
        let events = self.sse_buf.push(chunk);
        self.process_events(events)
    }

    pub fn finish(&mut self) -> Vec<Bytes> {
        let mut out = Vec::new();
        let tail = self.sse_buf.finish();
        out.extend(self.process_events(tail));

        match self.source {
            WireFormat::OpenAiResponses if self.target != WireFormat::OpenAiResponses => {
                for (ev, data) in flush_chat_to_responses(&mut self.chat_to_resp) {
                    out.push(format_sse_frame(Some(&ev), &data));
                }
            }
            WireFormat::AnthropicMessages if self.target != WireFormat::AnthropicMessages => {
                for (ev, data) in flush_chat_to_claude(&mut self.chat_to_claude) {
                    out.push(format_sse_frame(Some(&ev), &data));
                }
            }
            WireFormat::OpenAiChat if !self.done_emitted => {
                self.done_emitted = true;
                out.push(format_sse_done());
            }
            _ => {}
        }

        out
    }

    fn process_events(&mut self, events: Vec<SseEvent>) -> Vec<Bytes> {
        let mut out = Vec::new();
        for ev in events {
            let trimmed = ev.data.trim();
            if trimmed.is_empty() {
                continue;
            }
            if trimmed == "[DONE]" {
                if !self.seen_events.iter().any(|s| s == "[DONE]") && self.seen_events.len() < 16 {
                    self.seen_events.push("[DONE]".into());
                }
                if self.source == WireFormat::OpenAiChat && !self.done_emitted {
                    self.done_emitted = true;
                    out.push(format_sse_done());
                }
                continue;
            }

            let Ok(mut payload) = serde_json::from_str::<Value>(trimmed) else {
                if self.last_event_snippet.is_none() {
                    self.last_event_snippet = Some(trimmed.chars().take(400).collect());
                }
                continue;
            };
            let ev_label = ev
                .event
                .as_deref()
                .or_else(|| payload.get("type").and_then(Value::as_str))
                .unwrap_or("unknown");
            if !self.seen_events.iter().any(|s| s == ev_label) && self.seen_events.len() < 16 {
                self.seen_events.push(ev_label.to_string());
            }
            if self.stream_error.is_none()
                && let Some(err_msg) = extract_stream_error_message(ev_label, &payload)
            {
                self.stream_error = Some(err_msg);
            }
            if ev_label == "response.incomplete" {
                let resp_obj = payload.get("response");
                let status = resp_obj
                    .and_then(|r| r.get("status"))
                    .and_then(Value::as_str)
                    .unwrap_or("incomplete");
                let details = resp_obj
                    .and_then(|r| r.get("incomplete_details"))
                    .map(Value::to_string)
                    .unwrap_or_else(|| "null".into());
                let err = resp_obj
                    .and_then(|r| r.get("error"))
                    .map(Value::to_string)
                    .unwrap_or_else(|| "null".into());
                let out_len = resp_obj
                    .and_then(|r| r.get("output"))
                    .and_then(Value::as_array)
                    .map(|a| a.len())
                    .unwrap_or(0);
                let summary = format!(
                    "status={status} incomplete_details={details} error={err} output_len={out_len}"
                );
                self.last_event_snippet = Some(summary.chars().take(500).collect());
            } else if matches!(ev_label, "error" | "response.failed")
                || (!ev_label.ends_with(".delta")
                    && !matches!(ev_label, "response.created" | "response.in_progress"))
            {
                self.last_event_snippet = Some(trimmed.chars().take(400).collect());
            } else if self.last_event_snippet.is_none() {
                self.last_event_snippet = Some(trimmed.chars().take(400).collect());
            }

            self.usage.observe_payload(&payload);
            if self
                .rename_map
                .keys()
                .any(|wire| trimmed.contains(wire.as_str()))
            {
                restore_tool_names(&mut payload, &self.rename_map);
            }

            if self.source == self.target {
                out.push(format_sse_frame(ev.event.as_deref(), &payload));
                continue;
            }

            // Stage 1: target -> OpenAiChat chunks
            let chat_chunks = match self.target {
                WireFormat::OpenAiChat => vec![payload],
                WireFormat::OpenAiResponses => translate_responses_event_to_chat(
                    ev.event.as_deref(),
                    &payload,
                    &mut self.resp_to_chat,
                    &self.model,
                ),
                WireFormat::AnthropicMessages => translate_claude_event_to_chat(
                    ev.event.as_deref(),
                    &payload,
                    &mut self.claude_to_chat,
                    &self.model,
                ),
            };

            // Stage 2: OpenAiChat -> source format
            for chat_chunk in chat_chunks {
                match self.source {
                    WireFormat::OpenAiChat => {
                        out.push(format_sse_frame(None, &chat_chunk));
                    }
                    WireFormat::OpenAiResponses => {
                        for (ev_name, data) in translate_chat_chunk_to_responses(
                            &chat_chunk,
                            &mut self.chat_to_resp,
                            &self.model,
                        ) {
                            out.push(format_sse_frame(Some(&ev_name), &data));
                        }
                    }
                    WireFormat::AnthropicMessages => {
                        for (ev_name, data) in translate_chat_chunk_to_claude(
                            &chat_chunk,
                            &mut self.chat_to_claude,
                            &self.model,
                        ) {
                            out.push(format_sse_frame(Some(&ev_name), &data));
                        }
                    }
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn translates_chat_to_responses_and_restores_tool_names() {
        let chat_req = json!({
            "model": "muse-spark-1.3-contributor-free",
            "messages": [
                { "role": "system", "content": "be concise" },
                { "role": "user", "content": "check repo" }
            ],
            "tools": [{
                "type": "function",
                "function": {
                    "name": "list_files",
                    "description": "list",
                    "parameters": { "type": "object", "properties": {} }
                }
            }]
        });
        let resp_req = translate_request(
            WireFormat::OpenAiChat,
            WireFormat::OpenAiResponses,
            "muse-spark-1.3-contributor-free",
            &chat_req,
        );
        assert_eq!(resp_req["instructions"].as_str(), Some("be concise"));
        assert_eq!(resp_req["input"][0]["content"][0]["type"].as_str(), Some("input_text"));
        assert_eq!(resp_req["tools"][0]["name"].as_str(), Some("list_files"));
        assert_eq!(resp_req["tools"][0]["strict"].as_bool(), Some(false));

        let mut rename = ToolRenameMap::new();
        rename.insert("run_command".into(), "playwright_browser_run_code_unsafe".into());

        let mut st = StreamTranslator::new(
            WireFormat::OpenAiChat,
            WireFormat::OpenAiResponses,
            "muse-spark-1.3-contributor-free".into(),
            rename,
        );
        let sse_in = concat!(
            "event: response.output_item.added\n",
            "data: {\"type\":\"response.output_item.added\",\"item\":{\"type\":\"function_call\",\"id\":\"fc_1\",\"call_id\":\"call_1\",\"name\":\"run_command\"}}\n\n",
            "event: response.function_call_arguments.delta\n",
            "data: {\"type\":\"response.function_call_arguments.delta\",\"item_id\":\"fc_1\",\"delta\":\"{\\\"x\\\":1}\"}\n\n",
            "event: response.completed\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"input_tokens\":10,\"output_tokens\":5,\"total_tokens\":15}}}\n\n"
        );
        let frames = st.push_bytes(sse_in.as_bytes());
        let joined: String = frames
            .iter()
            .map(|b| String::from_utf8_lossy(b).into_owned())
            .collect();
        assert!(joined.contains("playwright_browser_run_code_unsafe"));
        assert_eq!(st.usage.total_tokens, 15);
    }
}
