use super::{
    format_reqwest_error, map_http_error, read_sse_stream, send_with_retry, LlmError, LlmRequest,
    LlmResponse, ModelInfo, Role,
};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc::UnboundedSender;

const ANTHROPIC_VERSION: &str = "2023-06-01";

#[derive(Serialize)]
struct AnthropicRequest {
    model: String,
    max_tokens: u32,
    temperature: f32,
    #[serde(skip_serializing_if = "Option::is_none")]
    system: Option<String>,
    messages: Vec<AnthropicMessage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    stream: Option<bool>,
}

#[derive(Deserialize)]
struct AnthropicStreamEvent {
    #[serde(rename = "type")]
    kind: String,
    delta: Option<AnthropicStreamDelta>,
    message: Option<AnthropicStreamMessage>,
    usage: Option<AnthropicUsage>,
}

#[derive(Deserialize)]
struct AnthropicStreamDelta {
    #[serde(rename = "type", default)]
    kind: String,
    #[serde(default)]
    text: String,
}

#[derive(Deserialize)]
struct AnthropicStreamMessage {
    usage: Option<AnthropicUsage>,
}

#[derive(Serialize)]
struct AnthropicMessage {
    role: String,
    content: String,
}

#[derive(Deserialize)]
struct AnthropicResponse {
    #[serde(default)]
    content: Vec<AnthropicBlock>,
    usage: Option<AnthropicUsage>,
}

#[derive(Deserialize)]
struct AnthropicBlock {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    text: String,
}

#[derive(Deserialize)]
struct AnthropicUsage {
    #[serde(default)]
    input_tokens: u64,
    #[serde(default)]
    output_tokens: u64,
}

pub async fn complete(
    http: &Client,
    base_url: &str,
    api_key: &str,
    model: &str,
    req: &LlmRequest,
) -> Result<LlmResponse, LlmError> {
    let url = format!("{base_url}/v1/messages");

    let messages = req
        .messages
        .iter()
        .map(|turn| AnthropicMessage {
            role: match turn.role {
                Role::User => "user".to_string(),
                Role::Assistant => "assistant".to_string(),
            },
            content: turn.content.clone(),
        })
        .collect();

    let payload = AnthropicRequest {
        model: model.to_string(),
        max_tokens: req.max_output_tokens,
        temperature: req.temperature,
        system: if req.system_prompt.trim().is_empty() {
            None
        } else {
            Some(req.system_prompt.clone())
        },
        messages,
        stream: None,
    };

    let resp = send_with_retry(|| {
        http.post(&url)
            .header("x-api-key", api_key)
            .header("anthropic-version", ANTHROPIC_VERSION)
            .json(&payload)
    })
    .await?;

    let status = resp.status().as_u16();
    let body = resp
        .text()
        .await
        .map_err(|e| LlmError::Network(format_reqwest_error(&e)))?;

    if status >= 400 {
        return Err(map_http_error("anthropic", model, status, &body));
    }

    let parsed: AnthropicResponse =
        serde_json::from_str(&body).map_err(|e| LlmError::ProviderError {
            provider: "anthropic".to_string(),
            status,
            message: format!("Failed to parse Anthropic JSON: {e}"),
        })?;

    let text = parsed
        .content
        .into_iter()
        .filter(|b| b.kind == "text")
        .map(|b| b.text)
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string();

    if text.is_empty() {
        return Err(LlmError::EmptyResponse {
            provider: "anthropic".to_string(),
        });
    }

    let (prompt_tokens, completion_tokens, total_tokens) = match parsed.usage {
        Some(u) => (
            u.input_tokens,
            u.output_tokens,
            u.input_tokens.saturating_add(u.output_tokens),
        ),
        None => (0, 0, 0),
    };

    Ok(LlmResponse {
        text,
        prompt_tokens,
        completion_tokens,
        total_tokens,
    })
}

pub async fn complete_stream(
    http: &Client,
    base_url: &str,
    api_key: &str,
    model: &str,
    req: &LlmRequest,
    delta_tx: UnboundedSender<String>,
) -> Result<LlmResponse, LlmError> {
    let url = format!("{base_url}/v1/messages");

    let messages = req
        .messages
        .iter()
        .map(|turn| AnthropicMessage {
            role: match turn.role {
                Role::User => "user".to_string(),
                Role::Assistant => "assistant".to_string(),
            },
            content: turn.content.clone(),
        })
        .collect();

    let payload = AnthropicRequest {
        model: model.to_string(),
        max_tokens: req.max_output_tokens,
        temperature: req.temperature,
        system: if req.system_prompt.trim().is_empty() {
            None
        } else {
            Some(req.system_prompt.clone())
        },
        messages,
        stream: Some(true),
    };

    let resp = send_with_retry(|| {
        http.post(&url)
            .header("x-api-key", api_key)
            .header("anthropic-version", ANTHROPIC_VERSION)
            .json(&payload)
    })
    .await?;

    let status = resp.status().as_u16();
    if status >= 400 {
        let body = resp
            .text()
            .await
            .map_err(|e| LlmError::Network(format_reqwest_error(&e)))?;
        return Err(map_http_error("anthropic", model, status, &body));
    }

    let mut full_text = String::new();
    let mut prompt_tokens = 0u64;
    let mut completion_tokens = 0u64;

    read_sse_stream(resp, |data| {
        if let Ok(ev) = serde_json::from_str::<AnthropicStreamEvent>(data) {
            match ev.kind.as_str() {
                "message_start" => {
                    if let Some(u) = ev.message.and_then(|m| m.usage) {
                        prompt_tokens = u.input_tokens;
                    }
                }
                "content_block_delta" => {
                    if let Some(d) = ev.delta {
                        if d.kind == "text_delta" && !d.text.is_empty() {
                            full_text.push_str(&d.text);
                            let _ = delta_tx.send(d.text);
                        }
                    }
                }
                "message_delta" => {
                    if let Some(u) = ev.usage {
                        if u.output_tokens > 0 {
                            completion_tokens = u.output_tokens;
                        }
                    }
                }
                _ => {}
            }
        }
    })
    .await?;

    let trimmed = full_text.trim().to_string();
    if trimmed.is_empty() {
        return Err(LlmError::EmptyResponse {
            provider: "anthropic".to_string(),
        });
    }

    Ok(LlmResponse {
        text: trimmed,
        prompt_tokens,
        completion_tokens,
        total_tokens: prompt_tokens.saturating_add(completion_tokens),
    })
}

#[derive(Deserialize)]
struct AnthropicModelsResponse {
    #[serde(default)]
    data: Vec<AnthropicModelEntry>,
}

#[derive(Deserialize)]
struct AnthropicModelEntry {
    id: String,
    #[serde(default)]
    display_name: Option<String>,
}

pub async fn list_models(
    http: &Client,
    base_url: &str,
    api_key: &str,
) -> Result<Vec<ModelInfo>, LlmError> {
    let url = format!("{base_url}/v1/models?limit=50");
    let resp = send_with_retry(|| {
        http.get(&url)
            .header("x-api-key", api_key)
            .header("anthropic-version", ANTHROPIC_VERSION)
    })
    .await?;

    let status = resp.status().as_u16();
    let body = resp
        .text()
        .await
        .map_err(|e| LlmError::Network(format_reqwest_error(&e)))?;

    if status >= 400 {
        return Err(map_http_error("anthropic", "models", status, &body));
    }

    let parsed: AnthropicModelsResponse =
        serde_json::from_str(&body).map_err(|e| LlmError::ProviderError {
            provider: "anthropic".to_string(),
            status,
            message: format!("Failed to parse Anthropic models JSON: {e}"),
        })?;

    Ok(parsed
        .data
        .into_iter()
        .map(|m| ModelInfo {
            id: m.id,
            display_name: m.display_name.filter(|s| !s.trim().is_empty()),
        })
        .collect())
}

pub async fn validate_key(http: &Client, base_url: &str, api_key: &str) -> Result<(), LlmError> {
    let url = format!("{base_url}/v1/models?limit=1");
    let resp = send_with_retry(|| {
        http.get(&url)
            .header("x-api-key", api_key)
            .header("anthropic-version", ANTHROPIC_VERSION)
    })
    .await?;

    let status = resp.status().as_u16();
    if status >= 400 {
        let body = resp.text().await.unwrap_or_default();
        return Err(map_http_error("anthropic", "models", status, &body));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::ChatTurn;
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[tokio::test]
    async fn parses_anthropic_response_and_usage() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/messages"))
            .and(header("x-api-key", "sk-ant-test"))
            .and(header("anthropic-version", ANTHROPIC_VERSION))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "content": [{ "type": "text", "text": "Control only what is in your power." }],
                "usage": { "input_tokens": 200, "output_tokens": 45 }
            })))
            .mount(&server)
            .await;

        let req = LlmRequest {
            system_prompt: "Speak as Marcus Aurelius.".into(),
            messages: vec![ChatTurn {
                role: Role::User,
                content: "Calm this group down".into(),
            }],
            temperature: 0.6,
            max_output_tokens: 512,
            json_mode: false,
        };

        let resp = complete(
            &Client::new(),
            &server.uri(),
            "sk-ant-test",
            "claude-sonnet-4-20250514",
            &req,
        )
        .await
        .unwrap();

        assert_eq!(resp.text, "Control only what is in your power.");
        assert_eq!(resp.prompt_tokens, 200);
        assert_eq!(resp.completion_tokens, 45);
        assert_eq!(resp.total_tokens, 245);
    }

    #[tokio::test]
    async fn lists_anthropic_models() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .and(header("x-api-key", "sk-ant-test"))
            .and(header("anthropic-version", ANTHROPIC_VERSION))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": [
                    { "id": "claude-sonnet-4-20250514", "display_name": "Claude Sonnet 4" },
                    { "id": "claude-3-5-haiku-20241022", "display_name": "Claude 3.5 Haiku" }
                ]
            })))
            .mount(&server)
            .await;

        let models = list_models(&Client::new(), &server.uri(), "sk-ant-test")
            .await
            .unwrap();
        assert_eq!(models.len(), 2);
        assert_eq!(models[0].id, "claude-sonnet-4-20250514");
        assert_eq!(models[0].display_name.as_deref(), Some("Claude Sonnet 4"));
    }

    #[tokio::test]
    async fn streams_anthropic_sse_deltas_and_usage() {
        let server = MockServer::start().await;
        let sse_body = concat!(
            "event: message_start\n",
            "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":75,\"output_tokens\":0}}}\n\n",
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"Stay \"}}\n\n",
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"stoic.\"}}\n\n",
            "event: message_delta\n",
            "data: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":14}}\n\n"
        );
        Mock::given(method("POST"))
            .and(path("/v1/messages"))
            .and(header("x-api-key", "sk-ant-test"))
            .and(header("anthropic-version", ANTHROPIC_VERSION))
            .respond_with(ResponseTemplate::new(200).set_body_string(sse_body))
            .mount(&server)
            .await;

        let req = LlmRequest {
            system_prompt: "Speak as Marcus Aurelius.".into(),
            messages: vec![ChatTurn {
                role: Role::User,
                content: "Wisdom?".into(),
            }],
            temperature: 0.6,
            max_output_tokens: 256,
            json_mode: false,
        };

        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let resp = complete_stream(
            &Client::new(),
            &server.uri(),
            "sk-ant-test",
            "claude-sonnet-4-20250514",
            &req,
            tx,
        )
        .await
        .unwrap();

        let mut chunks = Vec::new();
        while let Ok(c) = rx.try_recv() {
            chunks.push(c);
        }
        assert_eq!(chunks, vec!["Stay ", "stoic."]);
        assert_eq!(resp.text, "Stay stoic.");
        assert_eq!(resp.prompt_tokens, 75);
        assert_eq!(resp.completion_tokens, 14);
        assert_eq!(resp.total_tokens, 89);
    }
}
