use std::fs::File;
use std::future::poll_fn;
use std::pin::pin;
use std::time::Duration;

use reqwest::header::{ACCEPT, AUTHORIZATION, HeaderMap, HeaderValue};
use reqwest::{Client, RequestBuilder, Response, StatusCode};
use secrecy::{ExposeSecret, SecretString};
use serde_json::{Value, json};
use zeroize::Zeroizing;

use super::AnswerProgress;
use super::prompt::AssistantPrompt;
use super::provider::{Answer, AssistantError, DEFAULT_CODEX_MODEL, answer_schema};
use super::provider_profile::{Profile, Provider, normalize_base_url};

mod custom;
mod deepseek;
mod gemini;
mod stream;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(75);
// Agent backends run tools before answering; a Hermes turn can take minutes.
const CUSTOM_REQUEST_TIMEOUT: Duration = Duration::from_secs(600);
const CATALOG_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_CATALOG_BYTES: usize = 1024 * 1024;
const MAX_CATALOG_PAGES: usize = 100;
const ANTHROPIC_PAGE_SIZE: &str = "1000";
const ANTHROPIC_VERSION: &str = "2023-06-01";
const MAX_OUTPUT_TOKENS: u32 = 16_384;

// Codex shows a fixed list. API keys can only select IDs returned by /models.
const CODEX_MODELS: &[&str] = &[
    DEFAULT_CODEX_MODEL,
    "gpt-6.2-sol",
    "gpt-6.2-astra",
    "gpt-6.1-terra",
    "gpt-6.1-sol",
    "gpt-6-astra",
    "gpt-6-sol",
    "gpt-6-luna",
    "gpt-5.6-luna",
];

const OPENAI_MODELS: &[(&str, &str)] = &[
    ("gpt-6.3-astra", "GPT-6.3 Astra"),
    ("gpt-6.2-sol", "GPT-6.2 Sol"),
    ("gpt-6.2-astra", "GPT-6.2 Astra"),
    ("gpt-6.1-terra", "GPT-6.1 Terra"),
    ("gpt-6.1-sol", "GPT-6.1 Sol"),
    ("gpt-6-astra", "GPT-6 Astra"),
    ("gpt-6-sol", "GPT-6 Sol"),
    ("gpt-6-luna", "GPT-6 Luna"),
    ("gpt-5.6-sol", "GPT-5.6 Sol"),
    ("gpt-5.6-terra", "GPT-5.6 Terra"),
    ("gpt-5.6-luna", "GPT-5.6 Luna"),
];

const ANTHROPIC_MODELS: &[(&str, &str)] = &[
    ("claude-fable-5-2", "Claude Fable 5.2"),
    ("claude-opus-5-5", "Claude Opus 5.5"),
    ("claude-sonnet-5-5", "Claude Sonnet 5.5"),
    ("claude-haiku-5-5", "Claude Haiku 5.5"),
    ("claude-fable-5-1", "Claude Fable 5.1"),
];

fn model_catalog(provider: Provider) -> &'static [(&'static str, &'static str)] {
    match provider {
        Provider::OpenAi | Provider::Codex => OPENAI_MODELS,
        Provider::Anthropic => ANTHROPIC_MODELS,
        Provider::Gemini => gemini::MODELS,
        Provider::DeepSeek => deepseek::MODELS,
        Provider::Copilot => &[(super::copilot::AUTO, "Auto")],
        Provider::Ollama | Provider::Custom | Provider::Disconnected => &[],
    }
}

pub(super) fn model_label(provider: Provider, model: &str) -> &str {
    model_catalog(provider)
        .iter()
        .find(|(id, _)| *id == model)
        .map_or(model, |(_, label)| label)
}

#[derive(Clone)]
pub(super) struct ApiProviders {
    openai: String,
    anthropic: String,
    gemini: String,
    deepseek: String,
}

impl Default for ApiProviders {
    fn default() -> Self {
        Self {
            deepseek: "https://api.deepseek.com".into(),
            openai: "https://api.openai.com/v1".into(),
            gemini: "https://generativelanguage.googleapis.com/v1beta".into(),
            anthropic: "https://api.anthropic.com/v1".into(),
        }
    }
}

pub(super) fn codex_models() -> Vec<String> {
    CODEX_MODELS.iter().map(|id| (*id).to_owned()).collect()
}

impl ApiProviders {
    #[cfg(test)]
    pub(super) fn for_fixture(base: String) -> Self {
        Self {
            openai: base.clone(),
            deepseek: base.clone(),
            gemini: base.clone(),
            anthropic: base,
        }
    }

    fn base_url<'a>(
        &'a self,
        provider: Provider,
        custom: Option<&'a str>,
    ) -> Result<&'a str, AssistantError> {
        match provider {
            Provider::Custom => custom
                .filter(|url| normalize_base_url(url).as_deref() == Some(*url))
                .ok_or(AssistantError::CustomBaseUrl),
            Provider::OpenAi => Ok(&self.openai),
            Provider::DeepSeek => Ok(&self.deepseek),
            Provider::Gemini => Ok(&self.gemini),
            Provider::Anthropic => Ok(&self.anthropic),
            _ => Err(AssistantError::ProviderDisconnected),
        }
    }

    pub(super) async fn models(
        &self,
        provider: Provider,
        custom_base_url: Option<&str>,
        key: &SecretString,
        admit_request: impl Fn() -> Result<Option<File>, AssistantError>,
    ) -> Result<Vec<String>, AssistantError> {
        let base = self.base_url(provider, custom_base_url)?;
        let client = client(provider, CATALOG_TIMEOUT)?;
        let headers = headers(provider, key)?;
        let curated = model_catalog(provider);
        let endpoint = format!("{base}/models");

        tokio::time::timeout(CATALOG_TIMEOUT, async {
            let ids = if provider == Provider::Gemini {
                gemini::models(client, &endpoint, headers, admit_request).await?
            } else {
                fetch_models(client, provider, &endpoint, headers, admit_request).await?
            };

            // Custom endpoints list whatever they serve (for Hermes, the
            // profile name); there is no curated catalog to filter against.
            let models: Vec<String> = if provider == Provider::Custom {
                let mut models: Vec<String> = Vec::new();
                for id in ids {
                    if super::provider_profile::valid_custom_model(&id) && !models.contains(&id) {
                        models.push(id);
                    }
                }
                models
            } else {
                curated
                    .iter()
                    .filter(|(model, _)| ids.iter().any(|id| id == model))
                    .map(|(model, _)| (*model).into())
                    .collect()
            };
            if models.is_empty() {
                return Err(AssistantError::NoProviderModels);
            }

            Ok(models)
        })
        .await
        .map_err(|_| AssistantError::ProviderTimeout)?
    }

    pub(super) async fn answer(
        &self,
        profile: &Profile,
        key: &SecretString,
        prompt: &AssistantPrompt,
        progress: AnswerProgress,
        admit_request: impl Fn() -> Result<Option<File>, AssistantError>,
    ) -> Result<Answer, AssistantError> {
        let base = self.base_url(profile.provider, profile.base_url.as_deref())?;
        let (path, payload) = match profile.provider {
            Provider::OpenAi => ("responses".to_owned(), openai_request(profile, prompt)),
            Provider::Anthropic => ("messages".to_owned(), anthropic_request(profile, prompt)),
            Provider::Custom => (
                "chat/completions".to_owned(),
                custom::request(&profile.model, prompt),
            ),
            Provider::DeepSeek => {
                let available = self
                    .models(profile.provider, None, key, &admit_request)
                    .await?;
                if !available.contains(&profile.model) {
                    return Err(AssistantError::ProviderModel);
                }

                (
                    "chat/completions".to_owned(),
                    deepseek::request(&profile.model, prompt),
                )
            }
            Provider::Gemini => gemini::request(&profile.model, prompt)?,
            _ => return Err(AssistantError::ProviderDisconnected),
        };

        let timeout = if profile.provider == Provider::Custom {
            CUSTOM_REQUEST_TIMEOUT
        } else {
            REQUEST_TIMEOUT
        };
        let mut request = client(profile.provider, timeout)?
            .post(format!("{base}/{path}"))
            .headers(headers(profile.provider, key)?)
            .header(ACCEPT, stream::CONTENT_TYPE)
            .json(&payload);
        if profile.provider == Provider::Custom
            && let Some(session_id) = &prompt.session_id
        {
            // One Didakt conversation maps to one Hermes session. Other
            // OpenAI-compatible services ignore the unknown header.
            request = request.header("x-hermes-session-id", session_id);
        }
        let response = send_request(request, admit_request)
            .await
            .map_err(|error| custom_network_error(profile.provider, error))?;

        let response = if profile.provider == Provider::Gemini {
            gemini::check_response(response).await?
        } else {
            response
        };

        stream::read_answer(response, profile, &progress).await
    }
}

async fn send_request(
    request: RequestBuilder,
    admit_request: impl FnOnce() -> Result<Option<File>, AssistantError>,
) -> Result<Response, AssistantError> {
    let mut profile_lock = admit_request()?;
    let mut response = pin!(request.send());

    poll_fn(|context| {
        // Reqwest begins I/O when first polled. Release the lock before waiting for it.
        let result = response.as_mut().poll(context);
        drop(profile_lock.take());
        result
    })
    .await
    .map_err(network_error)
}

async fn fetch_models(
    client: Client,
    provider: Provider,
    endpoint: &str,
    headers: HeaderMap,
    admit_request: impl Fn() -> Result<Option<File>, AssistantError>,
) -> Result<Vec<String>, AssistantError> {
    let mut ids = Vec::new();
    let mut cursor = String::new();
    let mut remaining = MAX_CATALOG_BYTES;

    for _ in 0..MAX_CATALOG_PAGES {
        let mut request = client.get(endpoint).headers(headers.clone());
        if provider == Provider::Anthropic {
            request = request.query(&[("limit", ANTHROPIC_PAGE_SIZE)]);
            if !cursor.is_empty() {
                request = request.query(&[("after_id", cursor.as_str())]);
            }
        }

        let response = send_request(request, &admit_request)
            .await
            .map_err(|error| custom_network_error(provider, error))?;
        let page = read_json(response, &mut remaining).await?;
        let data = page["data"]
            .as_array()
            .ok_or(AssistantError::InvalidReply)?;
        ids.extend(
            data.iter()
                .filter_map(|entry| entry["id"].as_str().map(str::to_owned)),
        );

        if provider != Provider::Anthropic || page["has_more"] != true {
            return Ok(ids);
        }
        cursor = page["last_id"]
            .as_str()
            .filter(|id| !id.is_empty() && *id != cursor)
            .ok_or(AssistantError::InvalidReply)?
            .to_owned();
    }

    Err(AssistantError::InvalidReply)
}

fn openai_request(profile: &Profile, prompt: &AssistantPrompt) -> Value {
    json!({
        "model": profile.model,
        "instructions": prompt.instructions,
        "input": prompt.input,
        "stream": true,
        "store": false,
        "max_output_tokens": MAX_OUTPUT_TOKENS,
        "reasoning": {"effort": "low"},
        "text": {
            "format": {
                "type": "json_schema",
                "name": "paper_answer",
                "strict": true,
                "schema": answer_schema()
            }
        },
    })
}

fn anthropic_request(profile: &Profile, prompt: &AssistantPrompt) -> Value {
    let instructions = format!(
        "{}\n\nReturn only a JSON object matching this schema: {}",
        prompt.instructions,
        answer_schema()
    );

    json!({
        "model": profile.model,
        "system": instructions,
        "stream": true,
        "max_tokens": MAX_OUTPUT_TOKENS,
        "messages": [{"role": "user", "content": prompt.input}],
    })
}

fn client(provider: Provider, timeout: Duration) -> Result<Client, AssistantError> {
    let mut builder = Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(timeout)
        .redirect(reqwest::redirect::Policy::none());

    if matches!(provider, Provider::DeepSeek | Provider::Custom) {
        builder = builder.no_proxy();
    }

    builder.build().map_err(|_| AssistantError::ProviderNetwork)
}

fn headers(provider: Provider, key: &SecretString) -> Result<HeaderMap, AssistantError> {
    let mut headers = HeaderMap::new();
    let (name, value) = match provider {
        Provider::OpenAi | Provider::DeepSeek | Provider::Custom => {
            (AUTHORIZATION, format!("Bearer {}", key.expose_secret()))
        }
        Provider::Gemini => (
            reqwest::header::HeaderName::from_static("x-goog-api-key"),
            key.expose_secret().to_owned(),
        ),
        Provider::Anthropic => (
            reqwest::header::HeaderName::from_static("x-api-key"),
            key.expose_secret().to_owned(),
        ),
        _ => return Err(AssistantError::ProviderDisconnected),
    };
    let value = Zeroizing::new(value);
    let mut header =
        HeaderValue::from_str(&value).map_err(|_| AssistantError::ProviderCredentials)?;
    header.set_sensitive(true);
    headers.insert(name, header);

    if provider == Provider::Anthropic {
        headers.insert(
            "anthropic-version",
            HeaderValue::from_static(ANTHROPIC_VERSION),
        );
    }

    Ok(headers)
}

async fn read_json(response: Response, remaining: &mut usize) -> Result<Value, AssistantError> {
    check_status(response.status())?;
    read_body(response, remaining).await
}

async fn read_body(mut response: Response, remaining: &mut usize) -> Result<Value, AssistantError> {
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(network_error)? {
        *remaining = remaining
            .checked_sub(chunk.len())
            .ok_or(AssistantError::InvalidReply)?;
        bytes.extend_from_slice(&chunk);
    }

    serde_json::from_slice(&bytes).map_err(|_| AssistantError::InvalidReply)
}

fn check_status(status: StatusCode) -> Result<(), AssistantError> {
    match status {
        status if status.is_success() => Ok(()),
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
            Err(AssistantError::ProviderCredentials)
        }
        StatusCode::BAD_REQUEST | StatusCode::NOT_FOUND => Err(AssistantError::ProviderModel),
        StatusCode::PAYMENT_REQUIRED | StatusCode::TOO_MANY_REQUESTS => {
            Err(AssistantError::ProviderQuota)
        }
        _ => Err(AssistantError::ProviderNetwork),
    }
}

fn network_error(error: reqwest::Error) -> AssistantError {
    if error.is_timeout() {
        AssistantError::ProviderTimeout
    } else {
        AssistantError::ProviderNetwork
    }
}

fn custom_network_error(provider: Provider, error: AssistantError) -> AssistantError {
    // A refused connection usually means the local service is not running;
    // say so instead of blaming the network in general.
    if provider == Provider::Custom && error == AssistantError::ProviderNetwork {
        AssistantError::CustomUnreachable
    } else {
        error
    }
}
