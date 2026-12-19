use super::{map_http_error, LlmError, LlmRequest, LlmResponse, ModelInfo, Role};
use reqwest::Client;
use serde::{Deserialize, Serialize};

#[derive(Serialize)]
struct OpenAiRequest {
    model: String,
    messages: Vec<OpenAiMessage>,
    temperature: f32,
    max_tokens: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    response_format: Option<ResponseFormat>,
}

#[derive(Serialize)]
struct OpenAiMessage {
    role: String,
    content: String,
}

#[derive(Serialize)]
struct ResponseFormat {
    #[serde(rename = "type")]
    kind: String,
}

#[derive(Deserialize)]
struct OpenAiResponse {
    #[serde(default)]
    choices: Vec<OpenAiChoice>,
    usage: Option<OpenAiUsage>,
}

#[derive(Deserialize)]
struct OpenAiChoice {
    message: Option<OpenAiChoiceMessage>,
}

#[derive(Deserialize)]
struct OpenAiChoiceMessage {
    content: Option<String>,
}

#[derive(Deserialize)]
struct OpenAiUsage {
    #[serde(default)]
    prompt_tokens: u64,
    #[serde(default)]
    completion_tokens: u64,
    #[serde(default)]
    total_tokens: u64,
}

pub async fn complete(
    http: &Client,
    provider_name: &str,
    base_url: &str,
    api_key: &str,
    model: &str,
    req: &LlmRequest,
    is_openrouter: bool,
) -> Result<LlmResponse, LlmError> {
    let url = format!("{base_url}/chat/completions");

    let mut messages = Vec::with_capacity(req.messages.len() + 1);
    if !req.system_prompt.trim().is_empty() {
        messages.push(OpenAiMessage {
            role: "system".to_string(),
            content: req.system_prompt.clone(),
        });
    }
    for turn in &req.messages {
        messages.push(OpenAiMessage {
            role: match turn.role {
                Role::User => "user".to_string(),
                Role::Assistant => "assistant".to_string(),
            },
            content: turn.content.clone(),
        });
    }

    let payload = OpenAiRequest {
        model: model.to_string(),
        messages,
        temperature: req.temperature,
        max_tokens: req.max_output_tokens,
        response_format: if req.json_mode {
            Some(ResponseFormat {
                kind: "json_object".to_string(),
            })
        } else {
            None
        },
    };

    let mut builder = http.post(&url).bearer_auth(api_key).json(&payload);
    if is_openrouter {
        builder = builder.header("X-Title", "Cicerone Telegram Bot");
    }

    let resp = builder
        .send()
        .await
        .map_err(|e| LlmError::Network(e.to_string()))?;

    let status = resp.status().as_u16();
    let body = resp
        .text()
        .await
        .map_err(|e| LlmError::Network(e.to_string()))?;

    if status >= 400 {
        return Err(map_http_error(provider_name, model, status, &body));
    }

    let parsed: OpenAiResponse =
        serde_json::from_str(&body).map_err(|e| LlmError::ProviderError {
            provider: provider_name.to_string(),
            status,
            message: format!("Failed to parse OpenAI-compatible JSON: {e}"),
        })?;

    let text = parsed
        .choices
        .into_iter()
        .next()
        .and_then(|c| c.message)
        .and_then(|m| m.content)
        .unwrap_or_default()
        .trim()
        .to_string();

    if text.is_empty() {
        return Err(LlmError::EmptyResponse {
            provider: provider_name.to_string(),
        });
    }

    let (prompt_tokens, completion_tokens, total_tokens) = match parsed.usage {
        Some(u) => {
            let total = if u.total_tokens > 0 {
                u.total_tokens
            } else {
                u.prompt_tokens.saturating_add(u.completion_tokens)
            };
            (u.prompt_tokens, u.completion_tokens, total)
        }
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
struct OpenAiModelsResponse {
    #[serde(default)]
    data: Vec<OpenAiModelEntry>,
}

#[derive(Deserialize)]
struct OpenAiModelEntry {
    id: String,
    #[serde(default)]
    name: Option<String>,
}

pub async fn list_models(
    http: &Client,
    provider_name: &str,
    base_url: &str,
    api_key: &str,
    filter_openai_chat: bool,
) -> Result<Vec<ModelInfo>, LlmError> {
    let url = format!("{base_url}/models");
    let resp = http
        .get(&url)
        .bearer_auth(api_key)
        .send()
        .await
        .map_err(|e| LlmError::Network(e.to_string()))?;

    let status = resp.status().as_u16();
    let body = resp
        .text()
        .await
        .map_err(|e| LlmError::Network(e.to_string()))?;

    if status >= 400 {
        return Err(map_http_error(provider_name, "models", status, &body));
    }

    let parsed: OpenAiModelsResponse =
        serde_json::from_str(&body).map_err(|e| LlmError::ProviderError {
            provider: provider_name.to_string(),
            status,
            message: format!("Failed to parse models JSON: {e}"),
        })?;

    let mut models: Vec<ModelInfo> = parsed
        .data
        .into_iter()
        .filter(|m| !filter_openai_chat || is_openai_chat_model(&m.id))
        .map(|m| ModelInfo {
            id: m.id,
            display_name: m.name.filter(|s| !s.trim().is_empty()),
        })
        .collect();

    if filter_openai_chat {
        models.sort_by(|a, b| {
            openai_rank(&a.id)
                .cmp(&openai_rank(&b.id))
                .then_with(|| a.id.cmp(&b.id))
        });
    } else {
        models.sort_by(|a, b| a.id.cmp(&b.id));
    }
    models.dedup_by(|a, b| a.id == b.id);

    Ok(models)
}

fn is_openai_chat_model(id: &str) -> bool {
    let lower = id.to_lowercase();
    let is_chat_family = lower.starts_with("gpt-")
        || lower.starts_with("o1")
        || lower.starts_with("o3")
        || lower.starts_with("o4")
        || lower.starts_with("chatgpt-");
    if !is_chat_family {
        return false;
    }
    const EXCLUDE: &[&str] = &[
        "audio",
        "realtime",
        "transcribe",
        "tts",
        "whisper",
        "embedding",
        "moderation",
        "instruct",
        "image",
        "search",
        "diarize",
    ];
    !EXCLUDE.iter().any(|bad| lower.contains(bad))
}

fn openai_rank(id: &str) -> (u8, usize) {
    let lower = id.to_lowercase();
    let bucket = if lower.starts_with("gpt-5") {
        0
    } else if lower.starts_with("gpt-4.1") {
        1
    } else if lower.starts_with("o4") || lower.starts_with("o3") {
        2
    } else if lower.starts_with("gpt-4o") {
        3
    } else if lower.starts_with("o1") {
        4
    } else {
        5
    };
    (bucket, id.len())
}

pub async fn validate_key(
    http: &Client,
    provider_name: &str,
    base_url: &str,
    api_key: &str,
) -> Result<(), LlmError> {
    let url = format!("{base_url}/models");
    let resp = http
        .get(&url)
        .bearer_auth(api_key)
        .send()
        .await
        .map_err(|e| LlmError::Network(e.to_string()))?;

    let status = resp.status().as_u16();
    if status >= 400 {
        let body = resp.text().await.unwrap_or_default();
        return Err(map_http_error(provider_name, "models", status, &body));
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
    async fn parses_openai_response_and_usage() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/chat/completions"))
            .and(header("authorization", "Bearer sk-test"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "choices": [{
                    "message": { "role": "assistant", "content": "Seek the Golden Mean." }
                }],
                "usage": {
                    "prompt_tokens": 110,
                    "completion_tokens": 25,
                    "total_tokens": 135
                }
            })))
            .mount(&server)
            .await;

        let req = LlmRequest {
            system_prompt: "Speak as Aristotle.".into(),
            messages: vec![ChatTurn {
                role: Role::User,
                content: "Help us decide".into(),
            }],
            temperature: 0.5,
            max_output_tokens: 512,
            json_mode: false,
        };

        let resp = complete(
            &Client::new(),
            "openai",
            &server.uri(),
            "sk-test",
            "gpt-4o-mini",
            &req,
            false,
        )
        .await
        .unwrap();

        assert_eq!(resp.text, "Seek the Golden Mean.");
        assert_eq!(resp.prompt_tokens, 110);
        assert_eq!(resp.completion_tokens, 25);
        assert_eq!(resp.total_tokens, 135);
    }

    #[tokio::test]
    async fn lists_and_filters_openai_chat_models() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/models"))
            .and(header("authorization", "Bearer sk-test"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": [
                    { "id": "text-embedding-3-large" },
                    { "id": "gpt-4o-realtime-preview" },
                    { "id": "gpt-4o-mini" },
                    { "id": "gpt-4.1-mini" },
                    { "id": "o3-mini" },
                    { "id": "whisper-1" }
                ]
            })))
            .mount(&server)
            .await;

        let models = list_models(&Client::new(), "openai", &server.uri(), "sk-test", true)
            .await
            .unwrap();
        let ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, vec!["gpt-4.1-mini", "o3-mini", "gpt-4o-mini"]);
    }
}
