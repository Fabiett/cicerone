use super::{map_http_error, LlmError, LlmRequest, LlmResponse, ModelInfo, Role};
use reqwest::Client;
use serde::{Deserialize, Serialize};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct GeminiRequest {
    system_instruction: Option<GeminiContent>,
    contents: Vec<GeminiContent>,
    generation_config: GeminiGenerationConfig,
}

#[derive(Serialize, Deserialize)]
struct GeminiContent {
    #[serde(skip_serializing_if = "Option::is_none")]
    role: Option<String>,
    parts: Vec<GeminiPart>,
}

#[derive(Serialize, Deserialize)]
struct GeminiPart {
    text: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct GeminiGenerationConfig {
    temperature: f32,
    max_output_tokens: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    response_mime_type: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GeminiResponse {
    #[serde(default)]
    candidates: Vec<GeminiCandidate>,
    usage_metadata: Option<GeminiUsageMetadata>,
}

#[derive(Deserialize)]
struct GeminiCandidate {
    content: Option<GeminiContent>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GeminiUsageMetadata {
    #[serde(default)]
    prompt_token_count: u64,
    #[serde(default)]
    candidates_token_count: u64,
    #[serde(default)]
    thoughts_token_count: u64,
    #[serde(default)]
    total_token_count: u64,
}

pub async fn complete(
    http: &Client,
    base_url: &str,
    api_key: &str,
    model: &str,
    req: &LlmRequest,
) -> Result<LlmResponse, LlmError> {
    let url = format!("{base_url}/v1beta/models/{model}:generateContent");

    let contents = req
        .messages
        .iter()
        .map(|turn| GeminiContent {
            role: Some(match turn.role {
                Role::User => "user".to_string(),
                Role::Assistant => "model".to_string(),
            }),
            parts: vec![GeminiPart {
                text: turn.content.clone(),
            }],
        })
        .collect();

    let payload = GeminiRequest {
        system_instruction: if req.system_prompt.trim().is_empty() {
            None
        } else {
            Some(GeminiContent {
                role: None,
                parts: vec![GeminiPart {
                    text: req.system_prompt.clone(),
                }],
            })
        },
        contents,
        generation_config: GeminiGenerationConfig {
            temperature: req.temperature,
            max_output_tokens: req.max_output_tokens,
            response_mime_type: if req.json_mode {
                Some("application/json".to_string())
            } else {
                None
            },
        },
    };

    let resp = http
        .post(&url)
        .header("x-goog-api-key", api_key)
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
        return Err(map_http_error("gemini", model, status, &body));
    }

    let parsed: GeminiResponse =
        serde_json::from_str(&body).map_err(|e| LlmError::ProviderError {
            provider: "gemini".to_string(),
            status,
            message: format!("Failed to parse Gemini JSON: {e}"),
        })?;

    let text = parsed
        .candidates
        .into_iter()
        .next()
        .and_then(|c| c.content)
        .map(|c| {
            c.parts
                .into_iter()
                .map(|p| p.text)
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default()
        .trim()
        .to_string();

    if text.is_empty() {
        return Err(LlmError::EmptyResponse {
            provider: "gemini".to_string(),
        });
    }

    let (prompt_tokens, completion_tokens, total_tokens) = match parsed.usage_metadata {
        Some(u) => {
            let comp = u.candidates_token_count.saturating_add(u.thoughts_token_count);
            let total = if u.total_token_count > 0 {
                u.total_token_count
            } else {
                u.prompt_token_count.saturating_add(comp)
            };
            (u.prompt_token_count, comp, total)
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
#[serde(rename_all = "camelCase")]
struct GeminiModelsResponse {
    #[serde(default)]
    models: Vec<GeminiModelEntry>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GeminiModelEntry {
    name: String,
    #[serde(default)]
    display_name: Option<String>,
    #[serde(default)]
    supported_generation_methods: Vec<String>,
}

pub async fn list_models(
    http: &Client,
    base_url: &str,
    api_key: &str,
) -> Result<Vec<ModelInfo>, LlmError> {
    let url = format!("{base_url}/v1beta/models?pageSize=100");
    let resp = http
        .get(&url)
        .header("x-goog-api-key", api_key)
        .send()
        .await
        .map_err(|e| LlmError::Network(e.to_string()))?;

    let status = resp.status().as_u16();
    let body = resp
        .text()
        .await
        .map_err(|e| LlmError::Network(e.to_string()))?;

    if status >= 400 {
        if status == 400 && body.contains("API_KEY_INVALID") {
            return Err(LlmError::InvalidApiKey {
                provider: "gemini".to_string(),
            });
        }
        return Err(map_http_error("gemini", "models", status, &body));
    }

    let parsed: GeminiModelsResponse =
        serde_json::from_str(&body).map_err(|e| LlmError::ProviderError {
            provider: "gemini".to_string(),
            status,
            message: format!("Failed to parse Gemini models JSON: {e}"),
        })?;

    let mut models: Vec<ModelInfo> = parsed
        .models
        .into_iter()
        .filter(|m| {
            m.supported_generation_methods
                .iter()
                .any(|method| method == "generateContent")
        })
        .map(|m| {
            let id = m.name.trim_start_matches("models/").to_string();
            ModelInfo {
                id,
                display_name: m.display_name.filter(|s| !s.trim().is_empty()),
            }
        })
        .filter(|m| {
            let lower = m.id.to_lowercase();
            // Keep conversational Gemini/Gemma text models; exclude image/video/audio/embedding-only endpoints
            (lower.starts_with("gemini-") || lower.starts_with("gemma-"))
                && !lower.contains("embedding")
                && !lower.contains("imagen")
                && !lower.contains("veo")
                && !lower.contains("tts")
                && !lower.contains("robotics")
                && !lower.contains("native-audio")
                && !lower.contains("image-generation")
        })
        .collect();

    models.sort_by(|a, b| {
        gemini_rank(&a.id)
            .cmp(&gemini_rank(&b.id))
            .then_with(|| a.id.cmp(&b.id))
    });
    models.dedup_by(|a, b| a.id == b.id);

    Ok(models)
}

fn gemini_rank(id: &str) -> (u8, u8, usize) {
    let lower = id.to_lowercase();
    let gen = if lower.starts_with("gemini-3") {
        0
    } else if lower.starts_with("gemini-2.5") {
        1
    } else if lower.starts_with("gemini-2.0") {
        2
    } else if lower.starts_with("gemini-1.5") {
        3
    } else if lower.starts_with("gemini-") {
        4
    } else {
        5
    };
    let tier = if lower.contains("exp") || lower.contains("preview") {
        2
    } else if lower.contains("flash") || lower.contains("pro") {
        0
    } else {
        1
    };
    // Prefer shorter canonical aliases (e.g. `gemini-2.5-flash` before `gemini-2.5-flash-001`)
    (gen, tier, id.len())
}

pub async fn validate_key(http: &Client, base_url: &str, api_key: &str) -> Result<(), LlmError> {
    let url = format!("{base_url}/v1beta/models?pageSize=1");
    let resp = http
        .get(&url)
        .header("x-goog-api-key", api_key)
        .send()
        .await
        .map_err(|e| LlmError::Network(e.to_string()))?;

    let status = resp.status().as_u16();
    if status >= 400 {
        let body = resp.text().await.unwrap_or_default();
        // Gemini returns 400 with API_KEY_INVALID for malformed keys
        if status == 400 && body.contains("API_KEY_INVALID") {
            return Err(LlmError::InvalidApiKey {
                provider: "gemini".to_string(),
            });
        }
        return Err(map_http_error("gemini", "models", status, &body));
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
    async fn parses_gemini_response_including_thinking_tokens() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1beta/models/gemini-2.5-flash:generateContent"))
            .and(header("x-goog-api-key", "test-gemini-key"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "candidates": [{
                    "content": {
                        "role": "model",
                        "parts": [{ "text": "O tempora, o mores! Let us find common ground." }]
                    }
                }],
                "usageMetadata": {
                    "promptTokenCount": 320,
                    "candidatesTokenCount": 80,
                    "thoughtsTokenCount": 40,
                    "totalTokenCount": 440
                }
            })))
            .mount(&server)
            .await;

        let req = LlmRequest {
            system_prompt: "Speak as Cicero.".into(),
            messages: vec![ChatTurn {
                role: Role::User,
                content: "Resolve our debate".into(),
            }],
            temperature: 0.7,
            max_output_tokens: 1024,
            json_mode: false,
        };

        let resp = complete(
            &Client::new(),
            &server.uri(),
            "test-gemini-key",
            "gemini-2.5-flash",
            &req,
        )
        .await
        .unwrap();

        assert!(resp.text.contains("O tempora"));
        assert_eq!(resp.prompt_tokens, 320);
        assert_eq!(resp.completion_tokens, 120);
        assert_eq!(resp.total_tokens, 440);
    }

    #[tokio::test]
    async fn lists_and_filters_gemini_generate_content_models() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1beta/models"))
            .and(header("x-goog-api-key", "test-gemini-key"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "models": [
                    {
                        "name": "models/text-embedding-004",
                        "displayName": "Text Embedding",
                        "supportedGenerationMethods": ["embedContent"]
                    },
                    {
                        "name": "models/gemini-2.0-flash",
                        "displayName": "Gemini 2.0 Flash",
                        "supportedGenerationMethods": ["generateContent"]
                    },
                    {
                        "name": "models/gemini-2.5-flash",
                        "displayName": "Gemini 2.5 Flash",
                        "supportedGenerationMethods": ["generateContent"]
                    },
                    {
                        "name": "models/gemini-2.5-pro",
                        "displayName": "Gemini 2.5 Pro",
                        "supportedGenerationMethods": ["generateContent"]
                    },
                    {
                        "name": "models/gemini-2.5-flash-tts",
                        "displayName": "Gemini TTS",
                        "supportedGenerationMethods": ["generateContent"]
                    }
                ]
            })))
            .mount(&server)
            .await;

        let models = list_models(&Client::new(), &server.uri(), "test-gemini-key")
            .await
            .unwrap();
        let ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(
            ids,
            vec!["gemini-2.5-pro", "gemini-2.5-flash", "gemini-2.0-flash"]
        );
    }
}
