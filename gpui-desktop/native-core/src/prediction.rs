//! Ephemeral terminal prediction. No preference/database/diagnostic representation.
//! Only the UI's reviewed catalog prefix crosses this boundary, never a transcript.
use crate::{backend::runtime, network, Backend};
use reqwest::{header::HeaderValue, redirect, Client, Url};
use serde_json::{json, Value};
use std::{sync::Arc, time::Duration};
use zeroize::Zeroizing;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Provider {
    OpenAi,
    Claude,
}

impl Provider {
    pub fn defaults(self) -> (&'static str, &'static str) {
        match self {
            Self::OpenAi => ("https://api.openai.com/v1", "gpt-4o-mini"),
            Self::Claude => ("https://api.anthropic.com/v1", "claude-3-5-haiku-latest"),
        }
    }
}

pub struct Prediction {
    provider: Provider,
    endpoint: Url,
    model: String,
    key: Zeroizing<String>,
    min_chars: usize,
    delay: Duration,
}

impl Prediction {
    pub fn new(
        provider: Provider,
        base: &str,
        model: String,
        key: String,
        min_chars: usize,
        delay_ms: u64,
    ) -> Option<Self> {
        let key = Zeroizing::new(key);
        if !(1..=20).contains(&min_chars)
            || !(150..=2000).contains(&delay_ms)
            || !(1..=2048).contains(&key.len())
            || !key.bytes().all(|b| b.is_ascii_graphic())
            || !(1..=128).contains(&model.len())
            || !model
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.:/".contains(&b))
            || base.len() > 512
            || !base
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.:/".contains(&b))
            || base.contains(key.as_str())
            || model.contains(key.as_str())
        {
            return None;
        }
        let base = base.trim_end_matches('/');
        let path = match provider {
            Provider::OpenAi => "chat/completions",
            Provider::Claude => "messages",
        };
        let raw = format!("{base}/{path}");
        let endpoint = Url::parse(&raw).ok()?;
        // Reject ambiguous/misleading spellings and plaintext remote destinations.
        if endpoint.as_str() != raw
            || endpoint.host_str().is_none()
            || endpoint.port_or_known_default()? == 0
            || !(endpoint.scheme() == "https"
                || (endpoint.scheme() == "http" && endpoint.host_str() == Some("127.0.0.1")))
        {
            return None;
        }
        Some(Self {
            provider,
            endpoint,
            model,
            key,
            min_chars,
            delay: Duration::from_millis(delay_ms),
        })
    }

    pub fn endpoint(&self) -> &str {
        self.endpoint.as_str()
    }
    pub fn model(&self) -> &str {
        &self.model
    }
    pub fn min_chars(&self) -> usize {
        self.min_chars
    }
    pub fn delay(&self) -> Duration {
        self.delay
    }

    /// Dropping the UI task cancels the live HTTP future as well as its result.
    pub async fn predict(self: Arc<Self>, backend: Backend, input: String) -> Option<String> {
        struct Cancel(tokio::task::AbortHandle);
        impl Drop for Cancel {
            fn drop(&mut self) {
                self.0.abort();
            }
        }
        let task = runtime().ok()?.spawn(async move {
            let route = tokio::task::spawn_blocking(move || {
                let proxy = network::ProxySettings::load(backend.database()).ok()?;
                network::Route::from_settings(&proxy).ok()
            })
            .await
            .ok()??;
            self.fetch(route, &input).await
        });
        let _cancel = Cancel(task.abort_handle());
        task.await.ok()?
    }

    async fn fetch(&self, route: network::Route, input: &str) -> Option<String> {
        if self.endpoint.scheme() == "http" && route.has_proxy() {
            return None;
        }
        let client = route
            .configure_http(Client::builder())
            .redirect(redirect::Policy::none())
            .timeout(Duration::from_secs(3))
            .build()
            .ok()?;
        let system = "Complete this shell command. Reply only with the literal suffix to append, including any leading space. Use plain words and options only. No newline. If uncertain return nothing.";
        let user = json!({"role": "user", "content": input});
        let mut request = client.post(self.endpoint.clone());
        let mut body = json!({"model": self.model, "temperature": 0, "max_tokens": 32});
        let (name, mut auth) = match self.provider {
            Provider::OpenAi => {
                body["messages"] = json!([{"role": "system", "content": system}, user]);
                body["stop"] = json!(["\n", "\r"]);
                let token = Zeroizing::new(format!("Bearer {}", self.key.as_str()));
                ("authorization", HeaderValue::from_str(token.as_str()).ok()?)
            }
            Provider::Claude => {
                body["system"] = json!(system);
                body["messages"] = json!([user]);
                body["stop_sequences"] = json!(["\n", "\r"]);
                request = request.header("anthropic-version", "2023-06-01");
                ("x-api-key", HeaderValue::from_str(self.key.as_str()).ok()?)
            }
        };
        auth.set_sensitive(true);
        let mut response = request.header(name, auth).json(&body).send().await.ok()?;
        if !response.status().is_success() {
            return None;
        }
        let mut data = Vec::new();
        while let Some(chunk) = response.chunk().await.ok()? {
            if data.len() + chunk.len() > 16 * 1024 {
                return None;
            }
            data.extend_from_slice(&chunk);
        }
        let data: Value = serde_json::from_slice(&data).ok()?;
        let raw = match self.provider {
            Provider::OpenAi => data["choices"][0]["message"]["content"]
                .as_str()
                .or_else(|| data["choices"][0]["text"].as_str())?,
            Provider::Claude => data["content"]
                .as_array()?
                .iter()
                .find(|item| item["type"] == "text")?["text"]
                .as_str()?,
        };
        if raw.contains(self.key.as_str()) {
            return None;
        }
        suffix(input, raw).map(str::to_owned)
    }
}

// Never strip unsafe characters to salvage a model response. Reject the whole
// result, before painting or passing it to the conditional PTY append path.
fn suffix<'a>(input: &str, raw: &'a str) -> Option<&'a str> {
    if raw.len() > 160
        || !raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b" _-.".contains(&b))
    {
        return None;
    }
    let token = input.rsplit(' ').next()?;
    let text = raw
        .strip_prefix(input)
        .or_else(|| raw.strip_prefix(token))
        .unwrap_or(raw)
        .trim_end();
    (!text.is_empty()).then_some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prediction_config_rejects_credentials_in_urls_and_plaintext_remote_hosts() {
        let valid = |url, min, ms| {
            Prediction::new(
                Provider::OpenAi,
                url,
                "fixture".into(),
                "dummy-key".into(),
                min,
                ms,
            )
            .is_some()
        };
        for url in [
            "http://example.invalid/v1",
            "http://127.0.0.1.example.invalid",
            "https://user:pass@host/v1",
            "https://host/v1?secret",
            "https://host/#key",
            "http://127.0.0.1:0",
            "https://host/dummy-key",
            "https://host/../v1",
        ] {
            assert!(!valid(url, 2, 450));
        }
        assert!(valid("http://127.0.0.1:4040/v1", 1, 150));
        assert!(valid("https://example.invalid/v1/", 20, 2000));
        assert!(!valid("https://host", 21, 450));
        assert!(!valid("https://host", 2, 149));
    }

    #[test]
    fn prediction_accepts_only_single_literal_extensions() {
        for raw in [
            "",
            "git log",
            " --a\n",
            "\r",
            "a\tb",
            "\x1b[5m",
            "\x00",
            "\u{202e}",
            "a;pwd",
            "$(id)",
            "| x",
            "&& y",
            "`id`",
            &"a".repeat(161),
        ] {
            assert_eq!(suffix("git log", raw), None);
        }
        for raw in ["git log --oneline", "log --oneline", " --oneline"] {
            assert_eq!(suffix("git log", raw), Some(" --oneline"));
        }
    }
}
