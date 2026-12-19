use super::{map_http_error, LlmError, LlmRequest, LlmResponse, ModelInfo, Role};
use reqwest::Client;
use serde::{Deserialize, Serialize};

const ANTHROPIC_VERSION: &str = "2023-06-01";

#[derive(Serialize)]
struct AnthropicRequest {
    model: String,
    max_tokens: u32,
    temperature: f32,
    #[serde(skip_serializing_if = "Option::is_none")]
    system: Option<String>,
    messages: Vec<AnthropicMessage>,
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
    };

    let resp = http
        .post(&url)
        .header("x-api-key", api_key)
        .header("anthropic-version", ANTHROPIC_VERSION)
        .json(&payload)
        .send()
        .await
        .map_err(|e| LlmError::Network(e.to_string()))?;

    let status = resp.status().as_u16();
    let body = resp
        .text()
        .await
        .map_err(|e| LlmError::Network(e.to_string()))?;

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
    let resp = http
        .get(&url)
        .header("x-api-key", api_key)
        .header("anthropic-version", ANTHROPIC_VERSION)
        .send()
        .await
        .map_err(|e| LlmError::Network(e.to_string()))?;

    let status = resp.status().as_u16();
    let body = resp
        .text()
        .await
        .map_err(|e| LlmError::Network(e.to_string()))?;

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
    let resp = http
        .get(&url)
        .header("x-api-key", api_key)
        .header("anthropic-version", ANTHROPIC_VERSION)
        .send()
        .await
        .map_err(|e| LlmError::Network(e.to_string()))?;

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
}
