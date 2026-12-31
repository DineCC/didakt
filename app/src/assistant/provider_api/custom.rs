use serde_json::{Value, json};

use super::{
    Answer, AnswerProgress, AssistantError, AssistantPrompt, MAX_OUTPUT_TOKENS, answer_schema,
};
use crate::assistant::provider::parse_answer;

pub(super) fn request(model: &str, prompt: &AssistantPrompt) -> Value {
    // No response_format or thinking fields: agent backends such as Hermes
    // may reject or ignore vendor extensions. The schema travels in the
    // instructions and the reply is validated locally, as with DeepSeek.
    let instructions = format!(
        "{}\n\nReturn only a JSON object matching this schema: {}",
        prompt.instructions,
        answer_schema()
    );

    json!({
        "model": model,
        "stream": true,
        "max_tokens": MAX_OUTPUT_TOKENS,
        "messages": [
            {"role": "system", "content": instructions},
            {"role": "user", "content": prompt.input}
        ]
    })
}

/// Tolerant Chat Completions stream parser for agent backends. Hermes adds
/// `hermes.tool.progress` SSE events (filtered by event name before this
/// parser), `reasoning_content` deltas, tool-call deltas, and a usage-only
/// final chunk; all are ignored. The reported model may be an alias, so it
/// is not checked against the requested name.
#[derive(Default)]
pub(super) struct Stream {
    text: String,
    finished: bool,
}

impl Stream {
    pub(super) fn event(
        &mut self,
        data: &str,
        progress: &AnswerProgress,
    ) -> Result<Option<Answer>, AssistantError> {
        if data == "[DONE]" {
            return self.finish().map(Some);
        }

        let event: Value = serde_json::from_str(data).map_err(|_| AssistantError::InvalidReply)?;
        if !event["error"].is_null() {
            return Err(super::stream::stream_error(&event["error"]));
        }

        let Some(choices) = event["choices"].as_array() else {
            // Usage-only or otherwise content-free chunks carry no choices.
            return Ok(None);
        };
        let Some(choice) = choices.first() else {
            return Ok(None);
        };

        if let Some(usage) = event.get("usage") {
            progress.set_tokens(usage["total_tokens"].as_u64());
        }

        match choice["finish_reason"].as_str() {
            Some("stop" | "length") => self.finished = true,
            Some("cancelled") => return Err(AssistantError::InvalidReply),
            Some("error") => return Err(AssistantError::ProviderNetwork),
            _ => {}
        }

        let delta = &choice["delta"];
        // reasoning_content and tool_calls are deliberately not shown.
        match &delta["content"] {
            Value::Null => {}
            Value::String(text) => {
                super::stream::append_text(&mut self.text, text)?;
                progress.push(text)?;
            }
            Value::Array(parts) => {
                for part in parts {
                    if let Some(text) = part["text"].as_str() {
                        super::stream::append_text(&mut self.text, text)?;
                        progress.push(text)?;
                    }
                }
            }
            _ => return Err(AssistantError::InvalidReply),
        }

        Ok(None)
    }

    fn finish(&self) -> Result<Answer, AssistantError> {
        if self.text.trim().is_empty() {
            return Err(AssistantError::InvalidReply);
        }
        // Agent backends sometimes wrap the JSON in prose or a code fence
        // despite instructions. Fall back to the outermost object.
        parse_answer(self.text.as_bytes()).or_else(|_| {
            let start = self.text.find('{').ok_or(AssistantError::InvalidReply)?;
            let end = self.text.rfind('}').ok_or(AssistantError::InvalidReply)?;
            if end <= start {
                return Err(AssistantError::InvalidReply);
            }
            parse_answer(&self.text.as_bytes()[start..=end])
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assistant::provider_profile::normalize_base_url;

    fn prompt() -> AssistantPrompt {
        AssistantPrompt {
            kind: crate::assistant::prompt::PromptKind::Chat,
            instructions: "Use only the supplied paper.".into(),
            input: "Which site?".into(),
            supplied_pages: vec![1],
            session_id: Some("didakt-test".into()),
        }
    }

    #[test]
    fn request_is_plain_chat_completions_without_vendor_fields() {
        let body = request("didakt-bot", &prompt());
        assert_eq!(body["model"], "didakt-bot");
        assert_eq!(body["stream"], true);
        assert!(body.get("response_format").is_none());
        assert!(body.get("thinking").is_none());
        assert_eq!(body["messages"][1]["content"], "Which site?");
        assert!(
            body["messages"][0]["content"]
                .as_str()
                .unwrap()
                .contains("JSON object")
        );
    }

    #[test]
    fn stream_tolerates_hermes_reasoning_tool_and_usage_chunks() {
        let (progress, _updates) = AnswerProgress::channel();
        let mut stream = Stream::default();
        let answer_json =
            r#"{"passages":[{"text":"Ten photons.","pages":[3]}],"evidence_limit":""}"#;
        let chunks = [
            // Reasoning-only delta, as Hermes emits before the answer.
            r#"{"model":"didakt-bot","choices":[{"index":0,"delta":{"reasoning_content":"thinking"},"finish_reason":null}]}"#,
            // Tool-call delta from an agent backend.
            r#"{"model":"alias","choices":[{"index":0,"delta":{"tool_calls":[{"id":"1"}]},"finish_reason":null}]}"#,
            &format!(
                r#"{{"model":"alias","choices":[{{"index":0,"delta":{{"content":{}}},"finish_reason":null}}]}}"#,
                serde_json::to_string(answer_json).unwrap()
            ),
            r#"{"model":"alias","choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}"#,
            // Usage-only final chunk with no choices.
            r#"{"model":"alias","choices":[],"usage":{"total_tokens":42}}"#,
        ];
        for chunk in chunks {
            assert!(stream.event(chunk, &progress).unwrap().is_none());
        }
        let answer = stream.event("[DONE]", &progress).unwrap().unwrap();
        assert_eq!(answer.passages[0].text, "Ten photons.");
    }

    #[test]
    fn stream_extracts_json_wrapped_in_prose() {
        let (progress, _updates) = AnswerProgress::channel();
        let mut stream = Stream::default();
        let wrapped =
            "Here is the answer:\n```json\n{\"passages\":[],\"evidence_limit\":\"none\"}\n```";
        let chunk = format!(
            r#"{{"choices":[{{"delta":{{"content":{}}},"finish_reason":"stop"}}]}}"#,
            serde_json::to_string(wrapped).unwrap()
        );
        assert!(stream.event(&chunk, &progress).unwrap().is_none());
        let answer = stream.event("[DONE]", &progress).unwrap().unwrap();
        assert_eq!(answer.evidence_limit, "none");
    }

    #[test]
    fn stream_rejects_empty_and_error_replies() {
        let (progress, _updates) = AnswerProgress::channel();
        let mut stream = Stream::default();
        assert!(stream.event("[DONE]", &progress).is_err());
        let mut stream = Stream::default();
        assert_eq!(
            stream
                .event(r#"{"error":{"code":"invalid_api_key"}}"#, &progress)
                .unwrap_err(),
            AssistantError::ProviderCredentials
        );
    }

    #[test]
    fn base_urls_allow_loopback_http_and_reject_unsafe_forms() {
        assert_eq!(
            normalize_base_url("http://127.0.0.1:8642/v1/").as_deref(),
            Some("http://127.0.0.1:8642/v1")
        );
        assert_eq!(
            normalize_base_url(" http://localhost:1234/v1 ").as_deref(),
            Some("http://localhost:1234/v1")
        );
        assert_eq!(
            normalize_base_url("https://example.com/api").as_deref(),
            Some("https://example.com/api")
        );
        for invalid in [
            "",
            "127.0.0.1:8642/v1",
            "ftp://127.0.0.1/v1",
            "http://user:pass@127.0.0.1/v1",
            "http://127.0.0.1:8642/v1?key=secret",
            "http://127.0.0.1:99999/v1",
            "http:///v1",
            "http://exa mple.com/v1",
        ] {
            assert_eq!(normalize_base_url(invalid), None, "{invalid}");
        }
    }
}
